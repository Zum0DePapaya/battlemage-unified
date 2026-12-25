// ddff4833d895caf0, compute: CS_InverseFFT_X_16c3ce9c_Wrapped (256 x 1 x 1), Wave=NONE.
// Tessendorf 256-point 3-channel horizontal inverse FFT for ocean displacement (dx, dy, dz).
// Runs 7x per water frame (~0.36 ms/frame).
//
// Interface (matches translation 1:1):
// - b0, space0: UserData (8 dwords): ud[1].x = table 0
// - t252, space1: descriptor table slot lists
// - ResourceDescriptorHeap: CBV at table0 + 96, Texture2D<float4> at table0 + 0,
//   RWTexture2D<float4> at table0 + 32 and table0 + 64.
//
// Optimizations vs translated DXIL:
// - Single-partner butterfly (t ^ h) cuts SLM loads 2x (6 vs 12/stage) with 0 bank conflicts.
// - Register-only WaveReadLaneAt butterflies for stages m <= WaveGetLaneCount()
//   (stages 1..2 at SIMD8, 1..3 at SIMD16, 1..4 at SIMD32) with exact trig constants on stages 0..2.
// - Single-barrier ping-pong SLM for remaining stages: cuts total barriers 15 -> 4..6 (3x fewer).
// - Replaces software sin_turns/cos_turns wrappers with native sincos().

#include "view_heap_layout.hlsli"

cbuffer UserData : register(b0, space0) { uint4 ud[2]; };
ByteAddressBuffer table_lists : register(t252, space1);

static const float TWO_PI  = 6.28318548f;
static const float SQRT1_2 = 0.70710678f;

groupshared float3 s_re[2][256];
groupshared float3 s_im[2][256];

uint table_word(uint table0, uint byte_off)
{
    return table_lists.Load(((table0 + byte_off) >> 5u) << 2u);
}

float clean_qnan(float v)
{
    return (asuint(v) & 0x7fffffffu) == 0x7fc00000u ? 0.0f : v;
}

void butterfly_pair(inout float3 re, inout float3 im, float3 p_re, float3 p_im, bool hi, float cs, float sn)
{
    float3 a_re = hi ? p_re : re;
    float3 a_im = hi ? p_im : im;
    float3 b_re = hi ? re : p_re;
    float3 b_im = hi ? im : p_im;
    float3 tr = b_re * cs - b_im * sn;
    float3 ti = b_re * sn + b_im * cs;
    re = hi ? (a_re - tr) : (a_re + tr);
    im = hi ? (a_im - ti) : (a_im + ti);
}

void slm_stage(uint t, uint h, uint m, inout uint ping, inout float3 re, inout float3 im)
{
    s_re[ping][t] = re;
    s_im[ping][t] = im;
    GroupMemoryBarrierWithGroupSync();
    uint partner = t ^ h;
    float3 p_re = s_re[ping][partner];
    float3 p_im = s_im[ping][partner];
    ping ^= 1u;
    float ang = (TWO_PI / float(m)) * float(t & (h - 1u));
    float sn, cs;
    sincos(ang, sn, cs);
    butterfly_pair(re, im, p_re, p_im, (t & h) != 0u, cs, sn);
}

[numthreads(256, 1, 1)]
void main(uint3 gid : SV_GroupID, uint3 gtid : SV_GroupThreadID)
{
    uint t = gtid.x;
    uint x = (gid.x << 8u) + t;
    uint y = gid.y;
    uint table0 = ud[1].x;

    // Load CBV parameters from table0 + 96
    uint cb_w = table_word(table0, 96u);
    bool cb_heap = (cb_w >> 31u) != 0u;
    uint cb_slot = min(cb_heap ? HEAP_VIEW_SLOT : (cb_w & 0x0fffffffu), NULL_SLOT);
    uint cb_off  = cb_heap ? (cb_w << 4u) : 0u;
    ByteAddressBuffer cb = ResourceDescriptorHeap[cb_slot];
    uint4 r0 = cb.Load4(cb_off);
    uint4 r1 = cb.Load4(cb_off + 16u);
    uint4 r2 = cb.Load4(cb_off + 32u);
    uint4 r3 = cb.Load4(cb_off + 48u);

    float time_s = 0.001f * asfloat(r0.x);
    uint  casc   = r0.y;
    float scale_k = asfloat(casc == 2u ? r1.z : (casc == 1u ? r1.y : r1.x));
    float amp     = asfloat(casc == 2u ? r2.z : (casc == 1u ? r2.y : r2.x));
    float chop    = asfloat(casc == 2u ? r3.z : (casc == 1u ? r3.y : r3.x));

    // Sample initial spectrum H0(k) and H0(-k) from table0 + 0
    uint srv_slot = min(table_word(table0, 0u) & 0xcfffffffu, NULL_SLOT);
    Texture2D<float4> tex_h0 = ResourceDescriptorHeap[srv_slot];
    float2 h0_a = tex_h0.Load(int3(x, y, 0)).xy;
    float2 h0_b = tex_h0.Load(int3(256u - x, 256u - y, 0)).xy;

    float kx = scale_k * (float(x) - 128.0f);
    float ky = scale_k * (float(y) - 128.0f);
    float k_len = max(1e-6f, sqrt(kx * kx + ky * ky));
    float phase = time_s * sqrt(9.81f * k_len);
    float s, c;
    sincos(phase, s, c);

    float h_re = (h0_a.x + h0_b.x) * c - (h0_a.y + h0_b.y) * s;
    float h_im = (h0_a.x - h0_b.x) * s + (h0_a.y - h0_b.y) * c;

    float z_re = h_re * amp;
    float z_im = h_im * amp;
    float inv_k = 1.0f / k_len;
    float f_re = (-chop * z_im) * inv_k;
    float f_im = ( chop * z_re) * inv_k;

    // Store initial spectrum into SLM buffer 0 for stage-0 bit-reversal
    s_re[0][t] = float3(f_re * kx, f_re * ky, z_re);
    s_im[0][t] = float3(f_im * kx, f_im * ky, z_im);
    GroupMemoryBarrierWithGroupSync();

    // Stage 0 (m=2, h=1): bit-reversed load from SLM, W = +1 / -1
    uint b0 = reversebits(t & ~1u) >> 24u;
    uint b1 = reversebits((t & ~1u) | 1u) >> 24u;
    float sgn0 = (t & 1u) == 0u ? 1.0f : -1.0f;
    float3 re = s_re[0][b0] + sgn0 * s_re[0][b1];
    float3 im = s_im[0][b0] + sgn0 * s_im[0][b1];

    uint wcnt = WaveGetLaneCount();
    uint lane = WaveGetLaneIndex();
    uint ping = 1u;

    // Stage 1 (m=4, h=2): W_4^0 = (1,0), W_4^1 = (0,1)
    if (wcnt >= 4u)
    {
        float3 p_re = WaveReadLaneAt(re, lane ^ 2u);
        float3 p_im = WaveReadLaneAt(im, lane ^ 2u);
        bool hi = (t & 2u) != 0u;
        bool k1 = (t & 1u) != 0u;
        float3 a_re = hi ? p_re : re;
        float3 a_im = hi ? p_im : im;
        float3 b_re = hi ? re : p_re;
        float3 b_im = hi ? im : p_im;
        float3 tr = k1 ? -b_im : b_re;
        float3 ti = k1 ?  b_re : b_im;
        re = hi ? (a_re - tr) : (a_re + tr);
        im = hi ? (a_im - ti) : (a_im + ti);
    }
    else
    {
        slm_stage(t, 2u, 4u, ping, re, im);
    }

    // Stage 2 (m=8, h=4): exact W_8^{0..3}
    if (wcnt >= 8u)
    {
        float3 p_re = WaveReadLaneAt(re, lane ^ 4u);
        float3 p_im = WaveReadLaneAt(im, lane ^ 4u);
        uint k2 = t & 3u;
        float cs = (k2 == 0u) ? 1.0f : ((k2 == 2u) ? 0.0f : ((k2 == 1u) ? SQRT1_2 : -SQRT1_2));
        float sn = (k2 == 0u) ? 0.0f : ((k2 == 2u) ? 1.0f : SQRT1_2);
        butterfly_pair(re, im, p_re, p_im, (t & 4u) != 0u, cs, sn);
    }
    else
    {
        slm_stage(t, 4u, 8u, ping, re, im);
    }

    // Stage 3 (m=16, h=8)
    if (wcnt >= 16u)
    {
        float3 p_re = WaveReadLaneAt(re, lane ^ 8u);
        float3 p_im = WaveReadLaneAt(im, lane ^ 8u);
        float sn, cs;
        sincos((TWO_PI / 16.0f) * float(t & 7u), sn, cs);
        butterfly_pair(re, im, p_re, p_im, (t & 8u) != 0u, cs, sn);
    }
    else
    {
        slm_stage(t, 8u, 16u, ping, re, im);
    }

    // Stage 4 (m=32, h=16)
    if (wcnt >= 32u)
    {
        float3 p_re = WaveReadLaneAt(re, lane ^ 16u);
        float3 p_im = WaveReadLaneAt(im, lane ^ 16u);
        float sn, cs;
        sincos((TWO_PI / 32.0f) * float(t & 15u), sn, cs);
        butterfly_pair(re, im, p_re, p_im, (t & 16u) != 0u, cs, sn);
    }
    else
    {
        slm_stage(t, 16u, 32u, ping, re, im);
    }

    // Stages 5, 6, 7 (m=64, 128, 256): single-barrier ping-pong SLM
    slm_stage(t, 32u,  64u,  ping, re, im);
    slm_stage(t, 64u,  128u, ping, re, im);
    slm_stage(t, 128u, 256u, ping, re, im);

    // Store outputs: table0 + 32 = (re.x, re.y, im.x, im.y), table0 + 64 = (re.z, im.z, re.z, re.z)
    uint uav0_slot = min(table_word(table0, 32u) & 0xcfffffffu, NULL_SLOT);
    RWTexture2D<float4> uav0 = ResourceDescriptorHeap[uav0_slot];
    uav0[uint2(x, y)] = float4(clean_qnan(re.x), clean_qnan(re.y), clean_qnan(im.x), clean_qnan(im.y));

    uint uav1_slot = min(table_word(table0, 64u) & 0xcfffffffu, NULL_SLOT);
    RWTexture2D<float4> uav1 = ResourceDescriptorHeap[uav1_slot];
    float rz = clean_qnan(re.z);
    float iz = clean_qnan(im.z);
    uav1[uint2(x, y)] = float4(rz, iz, rz, rz);
}
