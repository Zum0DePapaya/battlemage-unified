// 811d22a5c9d794db, compute: CS_InverseFFT_Y_6f3df6ff_Wrapped (1 x 256 x 1), Wave=NONE.
// Tessendorf 256-point 3-channel vertical inverse FFT for ocean displacement (dx, dy, dz).
// Runs 7x per water frame (~0.48 ms/frame).
//
// Interface (matches translation 1:1):
// - b0, space0: UserData (8 dwords): ud[1].x = table 0
// - t252, space1: descriptor table slot lists
// - ResourceDescriptorHeap: Texture2D<float4> at table0 + 32 and table0 + 0,
//   RWTexture2D<float4> at table0 + 96 and table0 + 64.
//
// Optimizations vs translated DXIL:
// - Single-partner butterfly (t ^ h) cuts SLM loads 2x (6 vs 12/stage) with 0 bank conflicts.
// - Register-only WaveReadLaneAt butterflies for stages m <= WaveGetLaneCount()
//   (stages 1..2 at SIMD8, 1..3 at SIMD16, 1..4 at SIMD32) with exact trig constants on stages 0..2.
// - Single-barrier ping-pong SLM for remaining stages: cuts total barriers 15 -> 4..6 (3x fewer).
// - Final stage computes only real part (imaginary unused) and applies (-1)^(x+y) sign flip.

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

[numthreads(1, 256, 1)]
void main(uint3 gid : SV_GroupID, uint3 gtid : SV_GroupThreadID)
{
    uint t = gtid.y;
    uint x = gid.x;
    uint y = (gid.y << 8u) + t;
    uint table0 = ud[1].x;

    // Load horizontal FFT outputs from table0 + 32 and table0 + 0
    uint srv0_slot = min(table_word(table0, 32u) & 0xcfffffffu, NULL_SLOT);
    Texture2D<float4> tex_xy = ResourceDescriptorHeap[srv0_slot];
    float4 xy = tex_xy.Load(int3(x, y, 0));

    uint srv1_slot = min(table_word(table0, 0u) & 0xcfffffffu, NULL_SLOT);
    Texture2D<float4> tex_z = ResourceDescriptorHeap[srv1_slot];
    float2 z = tex_z.Load(int3(x, y, 0)).xy;

    s_re[0][t] = float3(xy.x, xy.y, z.x);
    s_im[0][t] = float3(xy.z, xy.w, z.y);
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

    // Stage 1 (m=4, h=2)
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

    // Stage 2 (m=8, h=4)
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

    // Stages 5, 6 (m=64, 128)
    slm_stage(t, 32u, 64u,  ping, re, im);
    slm_stage(t, 64u, 128u, ping, re, im);

    // Final stage 7 (m=256, h=128): only real part is needed
    s_re[ping][t] = re;
    s_im[ping][t] = im;
    GroupMemoryBarrierWithGroupSync();
    uint partner = t ^ 128u;
    float3 p_re = s_re[ping][partner];
    float3 p_im = s_im[ping][partner];
    float sn, cs;
    sincos((TWO_PI / 256.0f) * float(t & 127u), sn, cs);
    bool hi = (t & 128u) != 0u;
    float3 a_re = hi ? p_re : re;
    float3 b_re = hi ? re : p_re;
    float3 b_im = hi ? im : p_im;
    float3 tr = b_re * cs - b_im * sn;
    float3 out_re = hi ? (a_re - tr) : (a_re + tr);

    float sgn = ((x + y) & 1u) == 0u ? 1.0f : -1.0f;
    float dx = clean_qnan(out_re.x * sgn);
    float dy = clean_qnan(out_re.y * sgn);
    float dz = clean_qnan(out_re.z * sgn);

    uint uav0_slot = min(table_word(table0, 96u) & 0xcfffffffu, NULL_SLOT);
    RWTexture2D<float4> uav0 = ResourceDescriptorHeap[uav0_slot];
    uav0[uint2(x, y)] = float4(dx, dy, dx, dx);

    uint uav1_slot = min(table_word(table0, 64u) & 0xcfffffffu, NULL_SLOT);
    RWTexture2D<float4> uav1 = ResourceDescriptorHeap[uav1_slot];
    uav1[uint2(x, y)] = float4(dz, dz, dz, dz);
}
