// V11 static getter-coverage probe (REDESIGN_SPEC §1.3.1 Contract R item 6,
// §6.2 V11, §7 stage 1). Compile-only: takes the address of every ID3D11DeviceContext
// member the Contract R diagnostic draw needs under policy A (capture -> set ->
// restore). The probe fails to compile the moment the SDK lacks any one of them,
// which is exactly the fail-closed condition: a missing getter means that category
// cannot be captured, so R must stay disabled until a policy is established.
//
// Policy-B categories (UAVs) are deliberately absent: the proof is that the
// diagnostic PS declares no UAV outputs and R never calls
// OMSetRenderTargetsAndUnorderedAccessViews, so bound UAVs cannot affect the draw.
//
// Build: tools/probes/v11_getters/run_probe.ps1 (vcvars64 + cl /c).

#include <d3d11.h>
#include <cstdio>

// One entry per policy-A capture need. Member-pointer addresses are taken, never
// called: this translation unit is compiled, not run against a device.
#define PROBE_GETTER(name)                                                      \
    do {                                                                       \
        auto p = &ID3D11DeviceContext::name;                                   \
        (void)p;                                                              \
        std::printf("covered %s\n", #name);                                   \
    } while (0)

int main() {
    // IA — topology, input layout, VS, vertex (and index) buffers.
    PROBE_GETTER(IAGetPrimitiveTopology);
    PROBE_GETTER(IAGetInputLayout);
    PROBE_GETTER(IAGetVertexBuffers);
    PROBE_GETTER(IAGetIndexBuffer);
    // HS / GS / DS — shader plus their CB/sampler/SRV bindings, for restore.
    PROBE_GETTER(HSGetShader);
    PROBE_GETTER(HSGetConstantBuffers);
    PROBE_GETTER(HSGetSamplers);
    PROBE_GETTER(HSGetShaderResources);
    PROBE_GETTER(GSGetShader);
    PROBE_GETTER(GSGetConstantBuffers);
    PROBE_GETTER(GSGetSamplers);
    PROBE_GETTER(GSGetShaderResources);
    PROBE_GETTER(DSGetShader);
    PROBE_GETTER(DSGetConstantBuffers);
    PROBE_GETTER(DSGetSamplers);
    PROBE_GETTER(DSGetShaderResources);
    // VS / PS — shader plus CB/SRV/sampler bindings (PS values come from notion 1).
    PROBE_GETTER(VSGetShader);
    PROBE_GETTER(VSGetConstantBuffers);
    PROBE_GETTER(VSGetSamplers);
    PROBE_GETTER(VSGetShaderResources);
    PROBE_GETTER(PSGetShader);
    PROBE_GETTER(PSGetConstantBuffers);
    PROBE_GETTER(PSGetShaderResources);
    PROBE_GETTER(PSGetSamplers);
    // RS state, viewport and scissor rects.
    PROBE_GETTER(RSGetState);
    PROBE_GETTER(RSGetViewports);
    PROBE_GETTER(RSGetScissorRects);
    // OM render targets + DSV, blend and depth-stencil state.
    PROBE_GETTER(OMGetRenderTargets);
    PROBE_GETTER(OMGetBlendState);
    PROBE_GETTER(OMGetDepthStencilState);
    // Stream output targets (null for the pass, restored after).
    PROBE_GETTER(SOGetTargets);
    // Predication: capture and restore.
    PROBE_GETTER(GetPredication);
    // Setters the pass itself calls (presence proves the restore path exists).
    auto sp = &ID3D11DeviceContext::SetPredication;
    (void)sp;
    std::printf("covered SetPredication\n");

    std::printf("V11 PROBE: all policy-A getters present in this SDK\n");
    return 0;
}
