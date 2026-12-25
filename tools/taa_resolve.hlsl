// ---------------------------------------------------------------------------
// taa_resolve.hlsl -- temporal resolve pass for the Far Cry 3 TAA mod.
//
// This is a real temporal AA resolve: it reprojects the previous frame's color
// buffer into the current frame's view using the actual view/projection matrices, so
// parallax is handled by geometry rather than by a screen-space blur; clamps the
// reprojected history against a 3x3 neighbourhood of the current frame to kill
// ghosting, rejects history across depth discontinuities, and then exponentially
// averages current + history.
//
// What camera reprojection alone cannot do: compensate for object motion. A leaf
// that moved or changed alpha coverage between frames has no history that matches
// it, so animated foliage stays soft no matter how correct the camera math is.
// FC3 renders no velocity buffer to read (docs/MOTION_VECTOR.md §1), so the
// motion-vector stage below estimates the object's own screen motion by searching
// the history frame; it is opt-in via FC3_TAA_MOTIONVEC until an A/B says otherwise.
//
// The depth-discontinuity test in ClassifyReason below is also not yet temporal:
// gDepthTex is the *current* frame's depth, so comparing it at prevUv compares the
// current frame against itself at a displaced coordinate. Real rejection there needs
// a previous-depth buffer ping-ponged alongside the colour history. The motion-grid
// path below does have one: AddMotionHistory tests each tap against the ring's own
// previous-depth textures (gDepthRing0..2), so its rejection is genuinely temporal.
//
// The sub-pixel jitter that makes the accumulation converge is injected into
// the projection matrix upstream (stage 2b); this pass only assumes that the
// current and previous frames were rendered with different jitter offsets and
// tells it those offsets via gJitterCur / gJitterPrev.
//
// Built at build time by taaproxy/build.rs (tools/shaderc), which drives
// D3DCompile from C:\Windows\System32\d3dcompiler_47.dll and writes the DXBC
// bytecode to .cso files in OUT_DIR/shaders/. The proxy embeds those .cso
// blobs with include_bytes! so the game never loads the D3D compiler at
// runtime.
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
    // Runtime knob from the cfg word SKYGEOM. x > 0.5 accepts history taps whose
    // reprojected ray lands on geometry (sky-onto-geometry); 0 keeps the guard.
    float4 gSky;
    // Motion-vector stage. x = enable, y = search radius in pixels, z = depth cost
    // weight, w = colour cost weight. See docs/MOTION_VECTOR.md.
    float4 gMotionVec;
    // Pre/post draw texture-array offsets for this frame and its three predecessors.
    float4 gSightSlices;
};

Texture2D gCurTex : register(t0);
Texture2D gHistTex : register(t1);
#if DEPTH_REJECTION == 1
bool IsMaskedForeground(float depth)
{
    float distance = gProjCur.w / (depth + gProjCur.z);
    return depth < 1.0 && distance > 0.0 && distance < gInvRes.w;
}

Texture2D gDepthTex : register(t2);
#endif
// Motion-correct cyclic ring: raw frames k-1 (gRing0), k-2 (gRing1), k-3 (gRing2). Bound
// whenever a path that samples them can run -- the cyclic accumulation (gCyclic.x) or the
// motion grid (gCyclic.z, which reads the same ring through ResolveMotionGrid) -- with
// depth reprojection on; see bind_resolve_srvs in taaproxy/src/taa.rs. The branch that
// samples them is not taken otherwise, so unbound slots here are inert. Separate textures
// (not an array) so every sample uses a literal resource index -- FXC rejects a
// loop-variable index here.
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
// Linear: history only. The jitter offsets (rook 2x2 at +-0.25 px, or Halton(2,3)
// across the pixel) are sub-pixel; point-sampling history there rounds every sample
// to a single texel and discards the sub-pixel information the jitter exists to collect.
SamplerState gLinearClamp : register(s1);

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

// Reprojection outcome codes. One per early return in the reprojection path, in the
// order the checks run, so a pixel is classified by its FIRST rejection reason and the
// buckets are mutually exclusive: they sum to the pixel count, and nothing is counted
// twice. This exists so a run can say *where* samples disappear instead of only how
// many do -- a single accept/reject tally cannot tell "no depth" from "off screen".
//
// The codes are deliberately the real branches, not an idealised list: there is no
// separate reconstruction-failure return in the original code because a degenerate
// depth falls through to the w and bounds checks (NaN fails both comparisons), so
// R_RECON is an explicit check added here to make that case attributable rather than
// invisible.
#define R_ACCEPT  0u
#define R_SKY     1u  // depth >= 1 and no depth texture to reproject the direction with
#define R_RECON   2u  // depth + m22 == 0, or a non-finite view position
#define R_PREVW   3u  // prevClip.w <= 1e-5: behind the previous camera
#define R_OOB     4u  // reprojected uv outside the previous frame
#define R_PREVSKY 5u  // history sample is itself sky -- NOT a rejection
#define R_DEPTH   6u  // relative depth mismatch above gResolve.y
// Sky is no longer a rejection: a sky pixel is reprojected as a direction rather than a
// position (ReprojectSky). These two split the old R_SKY bucket so the histogram keeps
// sky separable from both the accepted population and the geometry rejections.
#define R_SKYDIR  7u  // sky direction lands on sky -- accumulates, NOT a rejection
#define R_SKYHIT  8u  // sky direction lands on geometry: something moved out from behind it

// Guarded rather than merely unreferenced in the nodepth permutation: the body reads
// gDepthTex, which that permutation does not declare at all, so an unguarded definition
// fails to compile even though ClassifyReason never calls it there.
#if DEPTH_REJECTION == 1
// Reproject a SKY pixel, which has no depth and therefore no position to move.
//
// The distinction that matters: a position carries w=1, so every translation in the
// matrix applies to it. A direction carries w=0, so the translation column contributes
// nothing and only rotation survives. That is exactly what sky needs -- it is infinitely
// far, so moving the camera shifts where its rays land by rotation alone. Reprojecting a
// sky *position* (what happens if depth==1 is fed to ReconstructView) puts the point on
// the far plane, ~7692 units out for this projection, and then camera translation drags
// it across the screen: that is the canopy-against-sky smear the old code rejected sky
// to avoid.
//
// Direction construction. ReconstructView gives
//     x_view = (ndc.x - Jx) * w / m00,  y_view = (ndc.y - Jy) * w / m11,
//     z_view = -m23 / (zNdc + m22),     w      = -z_view.
// A direction is invariant under scaling, so pick w = 1 and z_view = -1; the result is
// proportional to the true ray and normalisation removes the rest. For depth == 1 this
// is exactly the far-plane ray, so the two paths agree on direction.
//
// Jitter is removed from the current NDC for the same reason ReconstructView removes it:
// a sky pixel's screen position carries the same sub-pixel offset as any other. The
// previous side needs no correction -- gViewProjPrev already has the previous frame's
// offset baked in, which is why gJitterPrev stays zero.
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
    // w = 0 on both transforms: this is a direction, not a point. dirWorld already
    // carries w = 0, so it feeds the previous projection unchanged.
    float3 dirN = normalize(dirView);
    float4 dirWorld = mul(gInvViewCur, float4(dirN.x, dirN.y, dirN.z, 0.0));
    float4 prevClip = mul(gViewProjPrev, dirWorld);
    // prevClip.w = -z_prev_view. A ray pointing away from the camera has z_view < 0, so
    // w > 0; w <= 0 means the ray points behind the previous camera.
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
    // Sky onto sky is the case worth accumulating: the ray still misses everything, and
    // the sky is static in world space. If it lands on geometry instead, something moved
    // out from behind this ray and the history colour there is stale -- that is the
    // rejection gSky.x toggles: with it on, the tap is taken anyway and the pixel is
    // reported as accepted sky, so the mode-5 map matches the resolve's decision.
    float prevDepth = gDepthTex.Sample(gPointClamp, prevUv).r;
    return (prevDepth >= 1.0 || gSky.x > 0.5) ? R_SKYDIR : R_SKYHIT;
}
#endif

// Reproject this pixel into the previous frame and report why it did or did not work.
// prevUv is left at uv whenever the reprojection fails, so the caller can fall back to
// the current frame.
//
// Returning a reason rather than a clamped uv is the point of the design. The old
// version clamped |w| to 1e-6 and divided regardless, then let the clamp sampler hand
// back a border texel as if it were history -- an unrelated colour fed in as though it
// were valid, which is what produced hard-edged patches instead of a soft edge.
#if DEPTH_REJECTION == 1
uint ClassifyReason(float2 uv, float depth, out float2 prevUv)
{
    prevUv = uv;
    // Sky / cleared depth. Reprojected as a direction, not a position: see ReprojectSky.
    // This used to return R_SKY unconditionally, which threw away every sky pixel -- the
    // 41.2% of the frame that never accumulated history.
    if (depth >= 1.0)
    {
#if DEPTH_REJECTION == 1
        return ReprojectSky(uv, prevUv);
#else
        // No depth texture in this permutation, so there is nothing to reproject the
        // direction against and no way to tell sky from a cleared buffer. Say so by
        // rejecting, rather than blending a history sample we cannot validate.
        return R_SKY;
#endif
    }
    // Explicit reconstruction guard. ReconstructView divides by (depth + m22); at that
    // zero the view position is infinite and every downstream comparison is NaN, which
    // the w and bounds checks below happen to catch -- so this changes no outcome, it
    // only names the cause.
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
    // Depth-discontinuity test. Note what this actually compares: gDepthTex is the
    // *current* frame's depth, so prevDepth is the current depth at a displaced uv --
    // a local depth-gradient test, not a true current-vs-history comparison. A pixel
    // counted here is one sitting on a depth edge, which is what real temporal
    // rejection needs a previous-depth buffer to measure.
    float prevDepth = gDepthTex.Sample(gPointClamp, prevUv).r;
    if (prevDepth >= 1.0)
    {
        // History is sky. Blending it in would drag a cleared value into the frame, but
        // the original code did not reject it, so this bucket is reported and accepted:
        // changing that here would be a reprojection change disguised as a measurement.
        return R_PREVSKY;
    }
    // Relative, not absolute: depth is non-linear so a fixed epsilon would over-reject
    // near the camera and under-reject far away.
    float rel = abs(prevDepth - depth) / max(depth, 1e-6);
    return (rel > gResolve.y) ? R_DEPTH : R_ACCEPT;
}

// Colour for each reason, read back and counted byte-exactly by the proxy. Pure
// primaries at full 255 so an 8-bit readback cannot round two reasons together, and
// alpha pinned to 1.0. Sky is black, which is also what an undrawn render target looks
// like -- the decoder therefore reports unmatched pixels separately, and an all-zero
// histogram reads as "the draw did not run" rather than as "everything is sky".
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
        // Orange, at 0.4 rather than 0.5: 0.5 * 255 = 127.5, which an 8-bit target may
        // round to either 127 or 128. 0.4 lands on exactly 102, so the proxy's decoder
        // can match the byte exactly instead of guessing.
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
// Reproject to the historical frame's stable grid. The jittered raw texels
// are samples of those footprints. Check each bilinear tap against its own
// frame's depth in view units before it can contribute color.
//
// `motionPx` is the estimated object motion for this pixel (see ObjectMotion) and
// `motionScale` the frame gap this slot sits behind slot 0; together they shift
// the sample onto where the surface actually was, which is what lets a moving
// object contribute history instead of being rejected at every tap.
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
                    // lighting changes) disagrees with the current sample and loses
                    // weight; agreeing taps keep full weight.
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

// Sky reprojected into one motion-grid ring slot. Sky carries no depth, so it has no
// position to move; it is reprojected as a direction instead, exactly as ReprojectSky
// does above. w = 0 on both transforms leaves the translation columns out and keeps only
// rotation, which is what an infinitely distant ray actually undergoes when the camera
// moves. A tap is taken only where that slot's depth still reads as sky: the ray still
// misses everything there, so the slot's colour is the same sky. A tap that lands on
// geometry is history belonging to something that moved out from behind this ray --
// gSky.x > 0.5 accepts those taps as well (smearing risk accepted, runtime toggle).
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
    if (gSky.x > 0.5 || depths.Load(int3(px, 0)).r < 1.0)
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
// FC3 renders no velocity buffer. Its only previous-frame data is the motion-blur
// post FX's PreviousViewMatrix / PreviousViewProjectionMatrix, which reconstruct
// velocity from depth and those matrices -- camera motion only, no object motion.
// The binary's shader-parameter registry carries no velocity/flow/history texture
// name at all (docs/MOTION_VECTOR.md §1). So there is nothing to read, and this
// stage estimates the object's own screen motion instead.
//
// The camera-only reprojection says where a *static* world point lands in a
// history frame. When the surface itself moved -- foliage in wind, a fan blade,
// an animal -- that position holds a different surface, the depth check rejects
// the tap, and the pixel gets no history. This searches a window around the
// camera-only position for the history texel whose depth and colour best match
// the current pixel, and returns the offset from that position: the object's own
// motion, in pixels.
//
// The estimate is made once against ring slot 0 (the most recent history frame)
// and scaled by the frame gap for the older slots. That is exact for constant
// object velocity and approximate otherwise; the camera part of the displacement
// is already handled exactly by each slot's own view-projection.

// Cost of one candidate texel. Depth error is relative -- depth is non-linear, so
// an absolute epsilon would over-reject near the camera and under-reject far away
// -- and colour error is the largest linear-light channel difference.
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
// coordinates) and return the winning offset from that centre, in pixels. The
// centre is itself a candidate, so a pixel whose direct tap already matches best
// returns zero rather than a noise-driven offset.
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

// Object motion for the pixel at world position `world`, in pixels relative to
// where the camera-only reprojection of ring slot 0 puts it. Keep the direct
// sample if depth and color both agree, or the search finds no reliable match.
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

float4 ResolveMotionGrid(VSOut i, float4 cur, float depth, out float2 weights, out uint historyMask)
{
    weights = 0.0;
    historyMask = 0;
    int2 pixel = int2(i.pos.xy);
    if (SightAt(pixel, 0))
    {
        historyMask = 512u;
        return cur;
    }
    if (IsMaskedForeground(depth))
    {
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
        weights.x = accepted;
        historyMask = accepted > 0.0 ? 1u : 0u;
        return resolved;
    }
#endif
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
        float3 tolerance = 1.5 / 255.0;
        if (gCyclic.w > 0.5)
        {
            // Accept small changes only in channels with repeatable phase contrast.
            // A phase may drift by at most an eighth of the measured contrast,
            // and even the strongest contrast permits only six RGB8 levels.
            float3 high = max(max(cur.rgb, a), max(b, c));
            float3 low = min(min(cur.rgb, a), min(b, c));
            tolerance = clamp((high - low) * .125, tolerance, 6.0 / 255.0);
        }
        float3 older0 = gPreviousPhase0.Load(texel).rgb;
        float3 older1 = gPreviousPhase1.Load(texel).rgb;
        float3 older2 = gPreviousPhase2.Load(texel).rgb;
        float3 older3 = gPreviousPhase3.Load(texel).rgb;
        if (!maskedHistory && !rejectedHistory && all(abs(cur.rgb - older0) <= tolerance) &&
            all(abs(a - older1) <= tolerance) && all(abs(b - older2) <= tolerance) &&
            all(abs(c - older3) <= tolerance))
        {
            float3 sum = SdrToLinear(cur.rgb) + SdrToLinear(a) + SdrToLinear(b) + SdrToLinear(c);
            weights.x = 3.0;
            historyMask = 15; // alternate path: all three taps passed the phase-repeat check
            return float4(saturate(LinearToSdr(sum * .25)), cur.a);
        }
    }
    float3 curLin = SdrToLinear(cur.rgb);
    if (depth >= 1.0)
    {
        // Sky used to return the current frame here, which threw away every sky pixel's
        // history and left the sky un-averaged. Accumulate the slots that still read as
        // sky instead; with none of them landing on sky the average falls back to cur.
        float3 skySum = curLin;
        float skyWeight = 1.0;
        SkyTap(gRing0, gDepthRing0, gViewProjM2[0], i.uv, 1, skySum, skyWeight, historyMask);
        SkyTap(gRing1, gDepthRing1, gViewProjM2[1], i.uv, 2, skySum, skyWeight, historyMask);
        SkyTap(gRing2, gDepthRing2, gViewProjM2[2], i.uv, 3, skySum, skyWeight, historyMask);
        weights.x = skyWeight - 1.0;
        historyMask |= skyWeight > 1.0 ? 1u : 0u;
        return float4(saturate(LinearToSdr(skySum / skyWeight)), cur.a);
    }
    float2 screenJitter = float2(gJitterCur.x, -gJitterCur.y) * gInvRes.xy;
    float3 view = ReconstructView(i.uv + screenJitter, depth);
    if (!all(isfinite(view)) || view.z >= 0.0)
        return cur;
    float4 world = mul(gInvViewCur, float4(view, 1.0));
    float3 sum = curLin;
    float weight = 1.0;
    float rejected = 0.0;
    // Estimated once against the most recent history frame, then scaled by each
    // slot's frame gap. Zero when the stage is off or the direct tap already
    // matches, so an unchanged scene pays one depth load and no search.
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
    return weight > 1.0 ? float4(saturate(LinearToSdr(sum / weight)), cur.a) : cur;
}
#endif

float4 MainPS(VSOut i) : SV_Target
{
    const float2 uv = i.uv;
    float4 cur = gCurTex.Sample(gPointClamp, uv);

#if DEPTH_REJECTION == 1
    float depth = gDepthTex.Sample(gPointClamp, uv).r;
#else
    float depth = 1.0;
#endif

    // --- Diagnostics, selected by gResolve.z (FC3_TAA_SHOWDEPTH) ---------------
    // Three questions, in the order they have to be answered. Each returns before any
    // history logic, so the resolved output for that frame is the marker itself and the
    // ping-pong then feeds that marker back as history -- which is what makes mode 3 work
    // without any extra plumbing.
    //
    // Mode 6, motion-vector field (FC3_TAA_SHOWDEPTH=6). Paints the object motion
    // ObjectMotion estimates: red/green are the x/y components, half-range being
    // the search radius, blue is the magnitude. Sky and a stage that is off both
    // read as neutral, so the map says both "where motion was found" and "the
    // stage is not running". Needs the Motion Grid path, because it reads the
    // history rings; the nodepth permutation has no depth rings to search, so
    // every pixel there reads neutral instead of falling through to the mode-5
    // "no depth texture" marker.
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
    //
    // Mode 3, history feedback pulse. The decisive test: does the previous resolved frame
    // actually reach the next resolve? It bypasses reprojection, depth rejection and the
    // neighbourhood clamp and samples history at identical UVs, so nothing but feedback is
    // under test -- no camera motion, no jitter, no matrix precision, no depth.
    // jitter_cur.z carries the pulse flag from the proxy.
    //
    // Expected: the pulse frame is solid magenta, then the marker decays as w^n --
    // 100%, 90%, 81%, 65.6%, 53.1%, 43.1%, 34.9%, 20.6%, 12.2% at frames 0/1/2/4/6/8/10/15/20.
    // The pulse frame alone only proves the shader runs; the *decay* is what proves
    // feedback. A marker that vanishes immediately means history is not being read,
    // written, or is the wrong texture.
    // Mode 4, linearised depth. Raw hardware depth is strongly nonlinear: at the
    // near/far this camera uses, mid-distance geometry already sits above 0.99 and reads
    // as white. That is why the raw view looks far whiter than ReShade's DisplayDepth,
    // which linearises before displaying. ReconstructView's z recovery gives the true
    // view distance, so dividing by a reference distance produces something comparable.
    //
    // The reference is a constant, not the far plane: at zf~8000 every surface in a
    // typical scene collapses to near-black and the comparison proves nothing. Tuning it
    // is the whole point — it is the knob that matches ReShade.
    // Mode 5, rejection-reason map. Every pixel is painted with the colour of its FIRST
    // rejection reason, so the proxy can read the map back and turn it into a histogram
    // whose buckets sum to the pixel count. Tested before the other modes because the
    // chain selects descending.
    //
    // This replaces the history output with the map, so the ping-pong then feeds the map
    // back as history. Harmless: the mode returns before any history is read, and the
    // next frame's normal resolve overwrites it.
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

    // Mode 2, depth validity mask. Green where the depth buffer holds geometry, magenta
    // where it reads the cleared/far value that ClassifyReason's sky test (depth >= 1.0)
    // rejects.
    //
    // This is the second gate. If it comes back almost entirely magenta, the SRV is handing
    // back cleared values and the sky rejection is discarding every pixel -- which produces
    // exactly the observed symptom: a sharp image that never accumulates. Note the mask
    // tests depth only, not the full reprojection, so an off-screen prevUv is still green
    // here; that conflation is deliberate, this gate is about whether depth is usable at all.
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

    // Mode 1, depth as grayscale. Near dark, far white; a uniformly white screen means the
    // depth read is broken. Kept as the coarser companion to mode 2: it shows *how* depth
    // varies, not just whether it clears to 1.0.
    if (gResolve.z > 0.5)
    {
        return float4(depth, depth, depth, 1.0);
    }

#if DEPTH_REJECTION == 1
    if (gCyclic.z > 0.5)
    {
        float2 weights;
        uint historyMask;
        return ResolveMotionGrid(i, cur, depth, weights, historyMask);
    }
#endif

    // The four jitter phases are samples of one fixed texel footprint.
    if (gCyclic.y > 0.5)
    {
        int3 texel = int3(int2(i.pos.xy), 0);
        float4 current = gCurTex.Load(texel);
        float3 sum = SdrToLinear(current.rgb)
            + SdrToLinear(gRing0.Load(texel).rgb)
            + SdrToLinear(gRing1.Load(texel).rgb)
            + SdrToLinear(gRing2.Load(texel).rgb);
        return float4(saturate(LinearToSdr(sum * 0.25)), current.a);
    }

    // --- Motion-correct cyclic accumulation (gCyclic.x) -----------------------
    // Box average over one jitter cycle. Slot 0 is the current frame at uv (identity
    // reprojection); slots 1..3 are the raw frames k-1..k-3 from the ring, each
    // reprojected to the current frame through its own view-projection so motion is
    // aligned by geometry rather than smeared by raw-texel averaging. There is no EMA
    // here, so nothing compounds a per-frame interpolation low-pass. Reprojection
    // lands in each slot's jittered grid, so the offsets vary with the current
    // phase even at a stationary camera. If a slot reprojects off-screen it is
    // dropped from the average, and if none is in bounds the current frame is taken.
    // v1 leaves disocclusion to the in-bounds test plus the global reject below is NOT
    // applied here -- a new surface behind an old one can still contribute; the
    // per-slot depth-discontinuity test needs a ring of previous depths (follow-up).
    if (gCyclic.x > 0.5 && gResolve.w > 0.5)
    {
        float4 world0 = mul(gInvViewCur, float4(ReconstructView(uv, depth), 1.0));
        float3 acc = cur.rgb;
        float wsum = 1.0;
        // Frame k-1 (gRing0). Reproject the world point with that frame's VP; skip the slot
        // if it reprojects off-screen or behind the camera. Unrolled: literal resource
        // indices only (see the gRing0 declaration above).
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
        return float4(acc / wsum, cur.a);
    }

    // --- Reproject current pixel into the previous frame -------------------
    // The same classifier the mode-5 map uses, so the histogram cannot drift away from
    // what is actually rendered. A pixel whose reprojection fails takes the current frame
    // verbatim rather than reading a clamped border texel as history.
    float2 prevUv = uv;
#if DEPTH_REJECTION == 1
    uint reason = R_ACCEPT;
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
    // Two buckets are reported but not rejected. R_PREVSKY is one the original code did
    // not reject, so it stays accepted here: that change would be a reprojection change
    // disguised as a measurement. R_SKYDIR is the new sky-onto-sky case, and it is
    // accepted on the merits -- the sky is static in world space, so its history is valid
    // and accumulating it is the entire point of reprojection here.
#if DEPTH_REJECTION == 1
    bool reject = (reason != R_ACCEPT) && (reason != R_PREVSKY) && (reason != R_SKYDIR);
#else
    bool reject = false;
#endif

    float3 rgb;
    if (reject)
    {
        // New surface behind an old one, or no valid reprojection: take the current
        // frame verbatim.
        rgb = cur.rgb;
    }
    else
    {
        float4 hist = gHistTex.Sample(gLinearClamp, prevUv);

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
