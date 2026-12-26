// Shared Xe2-HPG (Arc B580) volumetric cloud / atmosphere gather template
// (Wave=NONE for GATHER_HAS_LOCAL_VOLUMES=0 classes 2/6; pinned [WaveSize(32)] for
// GATHER_HAS_LOCAL_VOLUMES=1 class 7 so the 8x4 group executes as one logical 32-lane wave).
// Structurally derived from the -Gis 80K-thread verified 8bbcbda6008eaa37 donor,
// lowered to larp-amd's native b0 ud[2] + t252/t253 + ResourceDescriptorHeap + HEAP_VIEW_SLOT
// contract (ZERO b128..b132 DirectConstant, ZERO slot 1u, ZERO WaveReadLaneFirst(gidx) & ~31u).
//
// Parameterized by wrapper defines (each wrapper MUST include "view_heap_layout.hlsli" at top-level
// BEFORE this header so apps/larp/build.rs compiles both 1M and heap-2097152/ variants):
//   GATHER_CLASS             : 2u (8bbcbda6), 6u (df3aef23), 7u (90f66a7c)
//   GATHER_BIT2              : 0 or 1 (ground/fog-mask cloud-height & scattering term)
//   GATHER_HAS_LOCAL_VOLUMES : 0 or 1 (Bit-0 froxel local fog volumes cluster loop; pins [WaveSize(32)])

#ifndef GATHER_CLASS
#error "GATHER_CLASS must be defined before including gather_classified_xe2.hlsli"
#endif
#ifndef GATHER_BIT2
#define GATHER_BIT2 0
#endif
#ifndef GATHER_HAS_LOCAL_VOLUMES
#define GATHER_HAS_LOCAL_VOLUMES 0
#endif

cbuffer UserData : register(b0, space0) { uint4 ud[2]; };

ByteAddressBuffer t_tables : register(t252, space1);
ByteAddressBuffer t_shifts : register(t253, space1);

SamplerState s0 : register(s0, space0);
SamplerState s1 : register(s1, space0);
SamplerState s2 : register(s2, space0);
SamplerState s3 : register(s3, space0);
SamplerState s4 : register(s4, space0);
SamplerState s5 : register(s5, space0);
SamplerState s6 : register(s6, space0);
SamplerComparisonState s7 : register(s7, space0);

static const uint RAW_MAX_OFFSET = 0x7fffffc0u;
static const uint SHIFT_MAX_SLOT = 2097151u;

// Unified 32-dword s_getpc-relative LUT (100% bit-identical across classes 2, 4, 6, 7;
// all trailing dwords past dword 31 are 0xbf9f0000u s_code_end padding).
static const uint k_code[32] =
{
    0x00000000u, 0x00000002u, 0x00000001u, 0x00000003u, 0x00000000u, 0x00000000u, 0x00000000u, 0x3f000000u,
    0x00000000u, 0x00000000u, 0x00000000u, 0x3f000000u, 0x00000000u, 0x00000000u, 0x00000000u, 0x3f000000u,
    0x3f000000u, 0x3f000000u, 0x00000000u, 0x3f000000u, 0x00000000u, 0x3f000000u, 0x00000000u, 0x3f000000u,
    0x3f000000u, 0x3f000000u, 0x3f000000u, 0x3f000000u, 0x00000000u, 0x00000000u, 0x00000000u, 0xbf810000u
};

uint load_k_code(uint idx)
{
    return (idx < 32u) ? k_code[idx] : 0xbf9f0000u;
}

// Cooperative 32-lane conflict-free SLM staging (1,408 B total; zero Xe2 SLM occupancy penalty).
// Layout:
//   [0..35]   : 36 SRV descriptor heap slots (clamped to NULL_SLOT)
//   [36..46]  : 11 CBV/Raw descriptor heap slots (cb128..132, rs128..133)
//   [48..58]  : 11 CBV/Raw byte bases
//   [64..103] : hoisted loop-invariant raw-buffer reads & reciprocals
//   [104..119]: extra uniform cached constants (Bit-0 / Bit-2 / derived reciprocals)
groupshared uint march_k[128];

// SRV slot indices inside march_k[0..35]
static const uint S_T0  = 0u;   // (0, 24) Texture3D<float4>
static const uint S_T1  = 1u;   // (0, 20) Texture2D<float4>
static const uint S_T2  = 2u;   // (0, 26) Texture3D<float4>
static const uint S_T3  = 3u;   // (0, 42) Texture2D<float4>
static const uint S_T4  = 4u;   // (0, 43) Texture3D<float4>
static const uint S_T5  = 5u;   // (0, 50) Texture2D<float4>
static const uint S_T6  = 6u;   // (1,  5) Texture2D<float4>
static const uint S_T7  = 7u;   // (0, 34) Texture2D<float4>
static const uint S_T8  = 8u;   // (0, 25) Texture2D<float4>
static const uint S_T9  = 9u;   // (0, 31) Texture2DArray<float4>
static const uint S_T10 = 10u;  // (0, 35) Texture3D<float4>
static const uint S_T11 = 11u;  // (0, 36) Texture2DArray<float4>
static const uint S_T12 = 12u;  // (0, 40) Texture3D<float4>
static const uint S_T13 = 13u;  // (0, 53) Texture3D<float4>
static const uint S_T14 = 14u;  // (0, 64) Texture2D<float4>
static const uint S_T15 = 15u;  // (0, 66) Texture2D<float4>
static const uint S_T16 = 16u;  // (0, 67) Texture2D<float4>
static const uint S_T17 = 17u;  // (0, 79) Texture3D<float4>
static const uint S_T18 = 18u;  // (0, 80) Texture3D<float4>
static const uint S_T19 = 19u;  // (0, 83) Texture3D<float4>
static const uint S_T20 = 20u;  // (0, 87) Texture3D<float4>
static const uint S_T21 = 21u;  // (0, 89) Texture1D<float4>
static const uint S_T22 = 22u;  // (0, 92) Texture3D<float4>
static const uint S_T23 = 23u;  // (0, 97) Texture3D<float4>
static const uint S_T24 = 24u;  // (0, 19) Texture2D<float4>
static const uint S_T25 = 25u;  // (0, 71) Texture2D<uint4>
static const uint S_T26 = 26u;  // (0, 75) Texture2DArray<float4>
static const uint S_T27 = 27u;  // (1,  1) Buffer<float4>
static const uint S_T28 = 28u;  // (1,  4) Texture2D<float4>
static const uint S_T29 = 29u;  // (1,  6) Texture2D<float4>
static const uint S_T30 = 30u;  // (1,  8) Texture2D<float4>
static const uint S_TB2_MASK   = 31u; // (0, 32) Texture2D<float4> (Bit 2)
static const uint S_TB2_HEIGHT = 32u; // (0, 90) Texture2D<float4> (Bit 2)
static const uint S_TB0_DEPTH  = 33u; // (0, 54) Texture2D<float4> (Bit 0)
static const uint S_TB0_CLUST  = 34u; // (0, 58) Texture3D<uint4>  (Bit 0)
static const uint S_TB0_COLORS = 35u; // (0,  5) Buffer<float4>    (Bit 0)

// Packed (table_idx << 16u) | entry for cooperative 32-lane resolution into march_k[0..35].
static const uint k_srv_desc[36] =
{
    (0u << 16u) | 24u, (0u << 16u) | 20u, (0u << 16u) | 26u, (0u << 16u) | 42u,
    (0u << 16u) | 43u, (0u << 16u) | 50u, (1u << 16u) |  5u, (0u << 16u) | 34u,
    (0u << 16u) | 25u, (0u << 16u) | 31u, (0u << 16u) | 35u, (0u << 16u) | 36u,
    (0u << 16u) | 40u, (0u << 16u) | 53u, (0u << 16u) | 64u, (0u << 16u) | 66u,
    (0u << 16u) | 67u, (0u << 16u) | 79u, (0u << 16u) | 80u, (0u << 16u) | 83u,
    (0u << 16u) | 87u, (0u << 16u) | 89u, (0u << 16u) | 92u, (0u << 16u) | 97u,
    (0u << 16u) | 19u, (0u << 16u) | 71u, (0u << 16u) | 75u, (1u << 16u) |  1u,
    (1u << 16u) |  4u, (1u << 16u) |  6u, (1u << 16u) |  8u, (0u << 16u) | 32u,
    (0u << 16u) | 90u, (0u << 16u) | 54u, (0u << 16u) | 58u, (0u << 16u) |  5u
};

// CBV / Raw descriptor indices inside march_k[36..46] (slots) and march_k[48..58] (bases)
static const uint B_CB128 = 0u;  // (0, 101)
static const uint B_CB129 = 1u;  // (1,  19)
static const uint B_CB130 = 2u;  // (0,  99)
static const uint B_CB131 = 3u;  // (1,  20)
static const uint B_CB132 = 4u;  // (0, 100)
static const uint B_RS128 = 5u;  // (0,   9)
static const uint B_RS129 = 6u;  // (0,   8)
static const uint B_RS130 = 7u;  // (0,   6)
static const uint B_RS131 = 8u;  // (0,  11)
static const uint B_RS132 = 9u;  // (1,   2)
static const uint B_RS133 = 10u; // (1,   0)

// Bit 17 = is_raw (needs t_shifts when hi==0); Bit 16 = table_idx; Bits 0..15 = entry.
static const uint k_buf_desc[11] =
{
    (0u << 17u) | (0u << 16u) | 101u,
    (0u << 17u) | (1u << 16u) |  19u,
    (0u << 17u) | (0u << 16u) |  99u,
    (0u << 17u) | (1u << 16u) |  20u,
    (0u << 17u) | (0u << 16u) | 100u,
    (1u << 17u) | (0u << 16u) |   9u,
    (1u << 17u) | (0u << 16u) |   8u,
    (1u << 17u) | (0u << 16u) |   6u,
    (1u << 17u) | (0u << 16u) |  11u,
    (1u << 17u) | (1u << 16u) |   2u,
    (1u << 17u) | (1u << 16u) |   0u
};

uint raw_off(uint base_off, uint off)
{
    uint sum = base_off + off;
    return min((sum < base_off) ? off : sum, RAW_MAX_OFFSET);
}

float4 cb_row(ByteAddressBuffer b, uint base, uint row)
{
    return asfloat(b.Load4(min(base + (row << 4u), RAW_MAX_OFFSET)));
}

uint cb_u1(ByteAddressBuffer b, uint base, uint byte_off)
{
    return b.Load(min(base + (byte_off & ~3u), RAW_MAX_OFFSET));
}

uint4 cb_u4(ByteAddressBuffer b, uint base, uint byte_off)
{
    return b.Load4(min(base + (byte_off & ~3u), RAW_MAX_OFFSET));
}

float4 cbv_row_mk(uint which, uint row)
{
    ByteAddressBuffer b = ResourceDescriptorHeap[march_k[36u + which]];
    return asfloat(b.Load4(min(march_k[48u + which] + (row << 4u), RAW_MAX_OFFSET)));
}

uint raw_load_u1(uint which, uint byte_off)
{
    ByteAddressBuffer b = ResourceDescriptorHeap[march_k[36u + which]];
    return b.Load(raw_off(march_k[48u + which], byte_off));
}

float raw_load_f1(uint which, uint byte_off) { return asfloat(raw_load_u1(which, byte_off)); }

float2 raw_load_f2(uint which, uint byte_off)
{
    ByteAddressBuffer b = ResourceDescriptorHeap[march_k[36u + which]];
    uint base = march_k[48u + which];
    return float2(asfloat(b.Load(raw_off(base, byte_off))), asfloat(b.Load(raw_off(base, byte_off + 4u))));
}

float3 raw_load_f3(uint which, uint byte_off)
{
    ByteAddressBuffer b = ResourceDescriptorHeap[march_k[36u + which]];
    uint base = march_k[48u + which];
    return float3(
        asfloat(b.Load(raw_off(base, byte_off))),
        asfloat(b.Load(raw_off(base, byte_off + 4u))),
        asfloat(b.Load(raw_off(base, byte_off + 8u))));
}

float4 raw_load_f4(uint which, uint byte_off)
{
    ByteAddressBuffer b = ResourceDescriptorHeap[march_k[36u + which]];
    uint base = march_k[48u + which];
    return float4(
        asfloat(b.Load(raw_off(base, byte_off))),
        asfloat(b.Load(raw_off(base, byte_off + 4u))),
        asfloat(b.Load(raw_off(base, byte_off + 8u))),
        asfloat(b.Load(raw_off(base, byte_off + 12u))));
}

Texture1D<float4>      get_t1d(uint idx)  { Texture1D<float4>      t = ResourceDescriptorHeap[march_k[idx]]; return t; }
Texture2D<float4>      get_t2d(uint idx)  { Texture2D<float4>      t = ResourceDescriptorHeap[march_k[idx]]; return t; }
Texture2D<uint4>       get_t2du(uint idx) { Texture2D<uint4>       t = ResourceDescriptorHeap[march_k[idx]]; return t; }
Texture2DArray<float4> get_t2da(uint idx) { Texture2DArray<float4> t = ResourceDescriptorHeap[march_k[idx]]; return t; }
Texture3D<float4>      get_t3d(uint idx)  { Texture3D<float4>      t = ResourceDescriptorHeap[march_k[idx]]; return t; }
Texture3D<uint4>       get_t3du(uint idx) { Texture3D<uint4>       t = ResourceDescriptorHeap[march_k[idx]]; return t; }
Buffer<float4>         get_buf(uint idx)  { Buffer<float4>         b = ResourceDescriptorHeap[march_k[idx]]; return b; }

RWTexture2D<float4> open_u2d(uint entry)
{
    uint slot = min(t_tables.Load(((ud[1].y >> 5u) + entry) << 2u), NULL_SLOT);
    RWTexture2D<float4> u = ResourceDescriptorHeap[slot];
    return u;
}

RWTexture3D<float4> open_u3d(uint entry)
{
    uint slot = min(t_tables.Load(((ud[1].y >> 5u) + entry) << 2u), NULL_SLOT);
    RWTexture3D<float4> u = ResourceDescriptorHeap[slot];
    return u;
}

float lmul(float a, float b)
{
    return ((a == 0.0f) || (b == 0.0f)) ? 0.0f : (a * b);
}

float finite_f(float v)
{
    return (asuint(v) & 0x7fffffffu) < 0x7f800000u ? v : 0.0f;
}

float3 finite_rgb(float3 v)
{
    return select((asuint(v) & 0x7fffffffu) < 0x7f800000u, v, 0.0f);
}

float med3_f32(float a, float b, float c)
{
    return max(min(a, b), min(max(a, b), c));
}

float hg_inv_pow15(float d)
{
    float r = rsqrt(max(1.0e-6f, d));
    return (r * r) * r;
}

float cascade_metric(float x, float y, float z, bool check_z)
{
    float m = max(abs(x), abs(y));
    return check_z ? max(5.0000005f * max(0.0f, abs(z - 0.5f) - 0.4f), m) : m;
}

// Hoisted uniform constant indices in march_k[64..119]
static const uint K_RS128_1756     = 64u;
static const uint K_RS128_1224     = 65u;
static const uint K_CASCADE0_ON    = 66u;
static const uint K_RS129_1024_X   = 67u;
static const uint K_RS129_1024_Y   = 68u;
static const uint K_RS129_1996_X   = 69u;
static const uint K_RS129_1996_Y   = 70u;
static const uint K_RS129_1996_Z   = 71u;
static const uint K_INV_RS129_1012 = 72u;
static const uint K_RS131_144_X    = 73u;
static const uint K_RS131_144_Y    = 74u;
static const uint K_RS131_144_Z    = 75u;
static const uint K_RS131_144_W    = 76u;
static const uint K_RS131_240      = 77u;
static const uint K_RS133_272_X    = 78u;
static const uint K_RS133_272_Y    = 79u;
static const uint K_RS133_272_Z    = 80u;
static const uint K_INV_167W       = 81u;
static const uint K_INV_138Z       = 82u;
static const uint K_INV_141W       = 83u;
static const uint K_INV_65W        = 84u;
static const uint K_RS130_X        = 85u;
static const uint K_RS130_Y        = 86u;
static const uint K_RS130_Z        = 87u;
static const uint K_V290_X         = 88u;
static const uint K_V290_Y         = 89u;
static const uint K_V290_Z         = 90u;
static const uint K_V290_W         = 91u;
static const uint K_INV_FROXEL_FAR = 92u;
static const uint K_RS132_56       = 93u;
static const uint K_B2_S148        = 94u;
static const uint K_B2_S152        = 95u;
static const uint K_B2_S160        = 96u;
static const uint K_B2_S164        = 97u;
static const uint K_RS133_328_X    = 98u;
static const uint K_RS133_328_Y    = 99u;
static const uint K_RS133_328_Z    = 100u;
static const uint K_RS132_52       = 101u;
static const uint K_CB132_1_X      = 102u;
static const uint K_CB132_1_Y      = 103u;
static const uint K_INV_62X        = 104u;

float mk_f(uint idx) { return asfloat(march_k[idx]); }
uint  mk_u(uint idx) { return march_k[idx]; }

#if GATHER_HAS_LOCAL_VOLUMES
[WaveSize(32)]
#endif
[numthreads(8, 4, 1)]
void main(uint3 gid : SV_GroupID, uint3 gtid : SV_GroupThreadID, uint gidx : SV_GroupIndex)
{
    // Phase 0: Cooperative 32-lane 1-way bank-conflict-free descriptor & uniform constant staging.
    {
        uint tab0_w = (ud[1].x >> 5u) << 2u;
        uint tab1_w = (ud[1].y >> 5u) << 2u;

        // Lanes 0..31 load SRV slots 0..31 (skip unused Bit-2/Bit-0 slots when disabled).
        if (gidx < 31u || GATHER_BIT2 != 0)
        {
            uint d0 = k_srv_desc[gidx];
            uint tbase0 = ((d0 >> 16u) != 0u) ? tab1_w : tab0_w;
            march_k[gidx] = min(t_tables.Load(tbase0 + ((d0 & 0xffffu) << 2u)), NULL_SLOT);
        }

        // Lanes 0..3 load optional Bit-2 (slot 32) & Bit-0 (slots 33..35) SRV slots.
#if GATHER_BIT2 || GATHER_HAS_LOCAL_VOLUMES
        if ((GATHER_BIT2 != 0 && gidx == 0u) || (GATHER_HAS_LOCAL_VOLUMES != 0 && gidx >= 1u && gidx < 4u))
        {
            uint d1 = k_srv_desc[32u + gidx];
            uint tbase1 = ((d1 >> 16u) != 0u) ? tab1_w : tab0_w;
            march_k[32u + gidx] = min(t_tables.Load(tbase1 + ((d1 & 0xffffu) << 2u)), NULL_SLOT);
        }
#endif

        // Lanes 0..10 resolve the 5 CBVs + 6 raw SRVs into SoA march_k[36..46] and march_k[48..58].
        if (gidx < 11u)
        {
            uint db = k_buf_desc[gidx];
            uint tbaseb = (((db >> 16u) & 1u) != 0u) ? tab1_w : tab0_w;
            uint w = t_tables.Load(tbaseb + ((db & 0xffffu) << 2u));
            bool hi = (w >> 31u) != 0u;
            march_k[36u + gidx] = min(hi ? HEAP_VIEW_SLOT : w, NULL_SLOT);
            uint b_off = hi ? (w << 4u) : (((db >> 17u) != 0u) ? t_shifts.Load(min(w, SHIFT_MAX_SLOT) << 2u) : 0u);
            march_k[48u + gidx] = b_off;
        }
    }
    GroupMemoryBarrierWithGroupSync();

    // Stage loop-invariant raw-buffer reads & reciprocals on thread 0 (zero bank conflicts, zero persistent VGPRs).
    if (gidx == 0u)
    {
        march_k[K_RS128_1756]     = raw_load_u1(B_RS128, 1756u);
        march_k[K_RS128_1224]     = raw_load_u1(B_RS128, 1224u);
        march_k[K_CASCADE0_ON]    = (raw_load_u1(B_RS128, 1324u) == 0x3f800000u) ? 9u : 8u;
        march_k[K_RS129_1024_X]   = raw_load_u1(B_RS129, 1024u);
        march_k[K_RS129_1024_Y]   = raw_load_u1(B_RS129, 1028u);
        march_k[K_RS129_1996_X]   = raw_load_u1(B_RS129, 1996u);
        march_k[K_RS129_1996_Y]   = raw_load_u1(B_RS129, 2000u);
        march_k[K_RS129_1996_Z]   = raw_load_u1(B_RS129, 2004u);
        march_k[K_INV_RS129_1012] = asuint(1.0f / (float)raw_load_u1(B_RS129, 1012u));
        march_k[K_RS131_144_X]    = raw_load_u1(B_RS131, 144u);
        march_k[K_RS131_144_Y]    = raw_load_u1(B_RS131, 148u);
        march_k[K_RS131_144_Z]    = raw_load_u1(B_RS131, 152u);
        march_k[K_RS131_144_W]    = raw_load_u1(B_RS131, 156u);
        march_k[K_RS131_240]      = raw_load_u1(B_RS131, 240u);
        march_k[K_RS133_272_X]    = raw_load_u1(B_RS133, 272u);
        march_k[K_RS133_272_Y]    = raw_load_u1(B_RS133, 276u);
        march_k[K_RS133_272_Z]    = raw_load_u1(B_RS133, 280u);
        march_k[K_INV_167W]       = asuint(1.0f / (0.0000001f + cbv_row_mk(B_CB128, 167u).w));
        march_k[K_INV_138Z]       = asuint(1.0f / cbv_row_mk(B_CB128, 138u).z);
        march_k[K_INV_141W]       = asuint(1.0f / (1.0f - cbv_row_mk(B_CB128, 141u).w));
        march_k[K_INV_65W]        = asuint(1.0f / cbv_row_mk(B_CB128, 65u).w);
        march_k[K_RS130_X]        = raw_load_u1(B_RS130, 0u);
        march_k[K_RS130_Y]        = raw_load_u1(B_RS130, 4u);
        march_k[K_RS130_Z]        = raw_load_u1(B_RS130, 8u);
        march_k[K_V290_X]         = raw_load_u1(B_RS129, 592u);
        march_k[K_V290_Y]         = raw_load_u1(B_RS129, 596u);
        march_k[K_V290_Z]         = raw_load_u1(B_RS129, 600u);
        march_k[K_V290_W]         = raw_load_u1(B_RS129, 604u);
        march_k[K_INV_FROXEL_FAR] = asuint(1.0f / raw_load_f1(B_RS129, 576u));
        march_k[K_RS132_56]       = raw_load_u1(B_RS132, 56u);
#if GATHER_BIT2
        march_k[K_B2_S148]        = raw_load_u1(B_RS129, 148u);
        march_k[K_B2_S152]        = raw_load_u1(B_RS129, 152u);
        march_k[K_B2_S160]        = raw_load_u1(B_RS129, 160u);
        march_k[K_B2_S164]        = raw_load_u1(B_RS129, 164u);
        march_k[K_INV_62X]        = asuint(1.0f / cbv_row_mk(B_CB128, 62u).x);
#endif
#if GATHER_HAS_LOCAL_VOLUMES
        march_k[K_RS133_328_X]    = raw_load_u1(B_RS133, 328u);
        march_k[K_RS133_328_Y]    = raw_load_u1(B_RS133, 332u);
        march_k[K_RS133_328_Z]    = raw_load_u1(B_RS133, 336u);
        march_k[K_RS132_52]       = raw_load_u1(B_RS132, 52u);
        float4 cb132_r1 = cbv_row_mk(B_CB132, 1u);
        march_k[K_CB132_1_X]      = asuint(cb132_r1.x);
        march_k[K_CB132_1_Y]      = asuint(cb132_r1.y);
#endif
    }
    GroupMemoryBarrierWithGroupSync();

    // Hoist the 5 uniform CBV ByteAddressBuffer handles + bases ONCE (eliminates ~200 in-loop CreateHandleFromHeap ops).
    ByteAddressBuffer cb128 = ResourceDescriptorHeap[march_k[36u + B_CB128]];
    uint cb128_base = march_k[48u + B_CB128];
    ByteAddressBuffer cb129 = ResourceDescriptorHeap[march_k[36u + B_CB129]];
    uint cb129_base = march_k[48u + B_CB129];
    ByteAddressBuffer cb130 = ResourceDescriptorHeap[march_k[36u + B_CB130]];
    uint cb130_base = march_k[48u + B_CB130];
    ByteAddressBuffer cb131 = ResourceDescriptorHeap[march_k[36u + B_CB131]];
    uint cb131_base = march_k[48u + B_CB131];
    ByteAddressBuffer cb132 = ResourceDescriptorHeap[march_k[36u + B_CB132]];
    uint cb132_base = march_k[48u + B_CB132];

    // Thread -> pixel via tile list t27 using GATHER_CLASS stride (2u, 6u, or 7u).
    float3 v27 = raw_load_f3(B_RS132, 40u);
    float2 v32 = raw_load_f2(B_RS132, 68u);
    uint2 v40 = uint2(raw_load_u1(B_RS128, 900u), raw_load_u1(B_RS128, 904u));
    float4 v44 = raw_load_f4(B_RS132, 16u);
    float2 v49yz = raw_load_f2(B_RS132, 32u);
    float4 cb128_151 = cb_row(cb128, cb128_base, 151u);
    float4 v61 = get_buf(S_T27).Load(min(((asuint(cb128_151.x) * asuint(cb128_151.y)) * GATHER_CLASS) + (gid.x + ud[1].w), 0x7ffffffu));
    uint v63 = asuint(v61.x);
    uint v68 = (((v63 >> 8u) & 255u) << 2u) + gtid.y;
    uint v69 = ((v63 << 3u) & 2040u) + gtid.x;
    uint v70 = v68 << 1u;
    Texture2D<float4> t6 = get_t2d(S_T6);
    float4 v73 = t6.Load(int3(v69, v68, 0));
    uint v76 = v69 << 1u;
    uint v83 = v69 / 3u;
    uint v84 = v68 / 3u;
    uint v86 = v83 * 3u;
    uint v88 = v84 * 3u;
    float v89y = t6.Load(int3(v86, v88, 0)).y;
    uint v90 = 1u + v86;
    float v92y = t6.Load(int3(v90, v88, 0)).y;
    uint v93 = 2u + v86;
    uint v94 = 1u + v88;
    uint v95 = 2u + v88;
    float v97y = t6.Load(int3(v93, v88, 0)).y;
    float v99y = t6.Load(int3(v86, v94, 0)).y;
    float v101y = t6.Load(int3(v90, v94, 0)).y;
    float v103y = t6.Load(int3(v86, v95, 0)).y;
    uint v104 = (uint)v73.x;
    bool v106 = 2u == v104;
    bool v107 = 3u == v104;
    uint v111 = select(v107 || v106, 1u | v70, v70);
    float v113y = t6.Load(int3(v93, v94, 0)).y;
    float v115y = t6.Load(int3(v90, v95, 0)).y;
    float v117y = t6.Load(int3(v93, v95, 0)).y;
    uint v118 = select(v107, v76, select(v106 || (1u == v104), 1u | v76, v76));
    float4 cb128_27 = cb_row(cb128, cb128_base, 27u);
    float v127 = cb128_27.y * (0.5f + ((float)v111));
    float v130 = cb128_27.x * (0.5f + ((float)v118));
    uint v133 = (uint)(v32.y * v127);
    float v134 = mad(v130, 2.0f, -1.0f);
    uint4 v142 = get_t2du(S_T25).Load(int3(min(v40.x + 0xffffffffu, (uint)(v32.x * v130)), min(v40.y + 0xffffffffu, v133 >> 4u), 0));
    float v146 = mad(v127, -2.0f, 1.0f);
    bool v153 = v73.y == max(max(max(max(max(max(max(max(max(0.0f, v89y), v92y), v97y), v99y), v101y), v113y), v103y), v115y), v117y);
    float v154 = mad(v44.x, v134, mad(v146, v44.y, v44.z));
    float v155 = mad(v44.w, v134, mad(v146, v49yz.x, v49yz.y));
    float v156 = mad(v27.x, v134, mad(v146, v27.y, v27.z));

    float v278 = 0.0f;
    if (0u != (v142.x & (1u << (15u & v133))))
    {
        float4 v253 = get_t2d(S_T28).GatherRed(s0, float2(v130, v127));
        float v260 = min(min(min(v253.x, v253.y), v253.z), v253.w);
        if (0.0f < v260)
        {
            float2 v267 = raw_load_f2(B_RS132, 8u);
            v278 = max(0.0f, lmul(v267.x, 1.0f / ((v267.y + 1.0f) - v260)));
        }
    }

    // View ray against atmosphere/cloud spheres.
    float v281 = mad(v156, v156, mad(v154, v154, v155 * v155));
    float v282 = 4.0f * v281;
    bool v283 = 0.0f == v281;
    float4 v290 = float4(mk_f(K_V290_X), mk_f(K_V290_Y), mk_f(K_V290_Z), mk_f(K_V290_W));
    float4 cb131_12 = cb_row(cb131, cb131_base, 12u);
    float4 cb128_145 = cb_row(cb128, cb128_base, 145u);
    float4 cb128_62 = cb_row(cb128, cb128_base, 62u);
    float4 cb130_2 = cb_row(cb130, cb130_base, 2u);
    float v303 = -cb131_12.x;
    float v305 = -cb131_12.y - v290.w;
    float v307 = -cb131_12.x - v290.z;
    float v308 = cb128_145.z;
    float v310 = v308 - cb131_12.z;
    float v311 = cb128_62.y + v308;
    float v312 = -cb131_12.y;
    float v316 = -cb131_12.z;
    float v321 = mad(v310, v156, mad(v307, v154, v305 * v155)) * 2.0f;
    float v325 = mad(v321, v321, -((mad(v310, v310, mad(v305, v305, v307 * v307)) - (v311 * v311)) * v282));
    bool v327 = (0.0f > v325) || v283;
    float v328 = sqrt(v325);
    float v330 = 1.0f / (v281 + v281);
    float v332 = -v321 - v328;
    float v333 = v328 - v321;
    float v337 = select(v327, -1.0f, lmul(v332, v330));
    float v341 = select(v327, -1.0f, lmul(v333, v330));
    float v351 = (-0.001f * cb131_12.x) - cb130_2.y;
    float v352 = (-0.001f * cb131_12.y) - cb130_2.z;
    float v353 = cb130_2.x + ((-0.001f * cb131_12.z) - cb130_2.w);
    float v361 = mad(v353, v156, mad(v351, v154, v352 * v155)) * 2.0f;
    float v363 = (mad(v353, v353, mad(v352, v352, v351 * v351)) - (cb130_2.x * cb130_2.x)) * v282;
    float v365 = mad(v361, v361, -v363);
    bool v367 = (0.0f > v365) || v283;
    float v368 = sqrt(v365);
    float v370 = -v361 - v368;
    float v371 = v368 - v361;
    float v374 = lmul(v371, v330);
    float v375 = select(v367, v363, v374);
    float v380 = select(v367, -1000.0f, 1000.0f * v374);
    float v382 = select(v367, -1000.0f, 1000.0f * lmul(v370, v330));
    uint v383 = asuint(v382);
    bool v386 = (0.0f < v380) && (0.0f < v382);
    float v401 = v375;
    uint v402 = v383;
    if (v386)
    {
        bool v394 = mk_f(K_RS132_56) < v73.y;
        v401 = select(v394, min(min(v73.y, v382), v380), v375);
        v402 = select(v394, 0u, 1u);
    }
    bool v404 = 0u != select(v386, v402, 1u);
    uint v422 = asuint((int)cb_row(cb128, cb128_base, 75u).x);
    float4 cb128_128 = cb_row(cb128, cb128_base, 128u);
    float v423 = min(cb128_128.z, select(v404, select(select(0.0f < v337, v404, 0.0f < v341), min(v73.y, max(v337, v341)), 0.0f), v401));
    float4 v426 = get_t2da(S_T26).Load(int4(63u & v118, 63u & v111, 0, 0));
    uint v439 = v422 & 0x3fffffffu;
    float4 cb132_0 = cb_row(cb132, cb132_base, 0u);
    uint frox_cx = (uint)(cb132_0.z * v130);
    uint frox_cy = (uint)(cb132_0.w * v127);
    float4 v444 = get_t2d(S_T29).Load(int3(frox_cx, frox_cy, 0));
    float4 cb128_150 = cb_row(cb128, cb128_base, 150u);
    uint v447 = (asuint(cb128_150.w) >> 9u) & 1u;
    float v450 = frac(mad(0.25f, (float)asint(load_k_code(v439)), v426.x));
    float v452 = select(v450 >= 1.0f, 0.99999994f, v450);
    float v462 = asfloat(0xffffffffu);
    uint v463 = v447;
    if ((asuint(cb128_150.w) & 512u) != 0u)
    {
        float4 v454 = get_t2d(S_T30).Load(int3(v69, v68, 0));
        v462 = v454.x;
        v463 = v447 & select(0xffffffffu != asuint(v454.x), 1u, 0u);
    }

    float v3786 = 0.0f, v3787 = 0.0f, v3788 = 0.0f, v3789 = 0.0f, v3790 = 0.0f, v3791 = 0.0f;
    float r_wind_out = 0.0f;
    float v3796 = v278;
    uint  v3797 = 0u;
    float v3798 = 0.0f, v3799 = 0.0f;
    float v3800 = 1.0f, v3801 = 1.0f, v3802 = 1.0f;
    float v3803 = 0.0f, v3804 = 0.0f;
    float v3805 = 1.0f, v3806 = 1.0f, v3807 = 1.0f;
    float v3808 = v278;
    float v3809 = 0.0f;

    float4 cb128_65 = cb_row(cb128, cb128_base, 65u);
    if ((cb128_65.z < 1.0f) && (v278 <= v423))
    {
        float v473 = rsqrt(max(v281, asfloat(0x00800000u)));
        float ray_len = v281 * v473;
        float v474 = v473 * v155;
        float v475 = v473 * v154;
        float v476 = v473 * v156;
        float4 cb128_160 = cb_row(cb128, cb128_base, 160u);
        float4 cb130_6 = cb_row(cb130, cb130_base, 6u);
        float4 cb128_73 = cb_row(cb128, cb128_base, 73u);
        float4 cb128_126 = cb_row(cb128, cb128_base, 126u);
        float4 cb128_71 = cb_row(cb128, cb128_base, 71u);
        float v506 = cb128_160.x * cb128_160.x;
        float v510 = cb130_6.w * cb130_6.w;
        float v511 = 1.0f - v506;
        float v519 = min(max(mad(cb128_73.z, v476, mad(cb128_73.x, v475, cb128_73.y * v474)), -1.0f), 1.0f);
        precise float v520 = -0.1429086f * (1.0f / (-1.67154f + cb128_126.w));
        float v523 = abs(v519);
        bool v527 = 0.0f < v519;
        float v528 = exp2(v520);
        precise float v530 = 11.964097f * (1.0f / (5.52825f + cb128_126.w));
        float v532 = mad(v519, v519, 1.0f);
        float v533 = sqrt(1.0f - v523);
        float v534 = mad(v523, mad(v523, mad(v523, -0.0187293f, 0.074261f), -0.2121144f), 1.5707288f);
        float v537 = v528 * v528;
        float v539 = v533 * v534;
        float v541 = mad(-v533, v534, 3.1415927f);
        float v544 = exp2(5.229611f - v530);
        precise float v545 = 0.8642969f * (1.0f / (-0.641583f + cb128_126.w));
        float v553 = 0.07957747f * (1.0f - v537);
        float4 v558 = get_t2d(S_T7).SampleLevel(s0, float2(select(v527, 0.4375f, 0.5625f), saturate(2.864789f * select(!(v523 >= 0.0f), v541, v539))), 0.0f);
        precise float v562 = 3.1837249f * (1.0f / (3.91029f + cb128_126.w));
        float v563 = 0.059683103f * v532;
        float v565 = exp2(-0.61882097f - v562);
        float v567 = -(v519 + v519);
        float v572 = v565 * v565;
        float v584 = 0.07957747f * (1.0f - v572);
        float v605 = ((0.119366206f * (1.0f - v510)) * (1.0f / (2.0f + v510))) * v532;
        float v609 = lmul(v553, hg_inv_pow15(mad(v567, v528, 1.0f + v537)));
        float v613 = saturate(1.9098593f * (-0.5235988f + select(!(-0.0f >= v519), v541, v539)));
        float v616 = mad(lmul(v584, hg_inv_pow15(mad(v567, v565, 1.0f + v572))) * mad(v519 * v519, v544, 1.0f), 1.0f / mad(1.0f + (v572 + v572), 0.33333334f * v544, 1.0f), -v609);
        float v617 = cb128_160.y * (0.07957747f * lmul(v511, hg_inv_pow15(mad(cb128_160.x, v567, 1.0f + v506))));
        float v620 = lmul(v605, hg_inv_pow15(mad(cb130_6.w, v567, 1.0f + v510)));
        float v621 = mad(exp2(-0.96067333f - v545), v616, v609);
        float v622 = asfloat(select(v527, asuint(cb128_71.x), asuint(cb128_71.y)));
        float v623 = v622 * v558.x;
        float v624 = v622 * v558.y;
        float v625 = v622 * v558.z;

#if GATHER_HAS_LOCAL_VOLUMES
        // Bit-0 local-fog cluster depth range (table0 entry 54 + rs132[52] + cb132[1].xy).
        float lf_depth_y = get_t2d(S_TB0_DEPTH).Load(int3(frox_cx, frox_cy, 0)).y;
        float lf_far = med3_f32(lf_depth_y, mk_f(K_RS132_52), mk_f(K_CB132_1_Y));
        float lf_inv_span = 1.0f / (lf_far - mk_f(K_CB132_1_X));
#endif

        uint  v627 = 0u;
        float v629 = 0.0f, v630 = 0.0f, v631 = 0.0f;
        float v632 = v278;
        float v633 = 0.0f, v634 = 0.0f, v635 = 0.0f;
        float r_wind_w = 0.0f;
        float v640 = v278;
        uint  v641 = 0u;
        float v642 = 0.0f, v643 = 0.0f;
        float v644 = 1.0f, v645 = 1.0f, v646 = 1.0f;
        float v647 = 0.0f, v648 = 0.0f, v649 = 0.0f;
        float v650 = 1.0f, v651 = 1.0f, v652 = 1.0f;
        uint  v653 = asuint(cb128_145.y);
        float v654 = 0.1f;

        [loop] for (;;)
        {
            float v659 = min(v654, max(0.01f, v423 - v632));
            float v660 = mad(v659, v452, v632);
            float v661 = min(v660, v423);
            float v1653 = v661 * v154;
            float v1654 = v661 * v155;
            float v1655 = v661 * v156;
            float v662 = v1654 + v312;
            float v663 = v1653 + v303;
            float v664 = v1655 + v316;
            float v665 = v662 - v290.w;
            float v666 = v663 - v290.z;
            float v667 = v308 + v664;
            float v668 = 0.001f * v662;
            float v669 = 0.001f * v663;
            float v674 = mad(0.001f, v664, cb130_2.x);
            float v675 = sqrt(mad(v667, v667, mad(v666, v666, v665 * v665)));
            float v679 = sqrt(mad(v674, v674, mad(v669, v669, v668 * v668)));
            float v675_h = v675 - v308;
            float v682 = saturate((v675_h - cb128_62.x) * cb128_62.z);

            float v709 = v674, v710 = v669, v711 = v668;
            if ((0.05f + cb130_2.x) >= v679)
            {
                float v686 = v679 - cb130_2.x;
                float v687 = 1.0f / v679;
                float v704 = cb130_2.x + med3_f32(v686, 0.05f, cb_row(cb130, cb130_base, 5u).x - cb130_2.x);
                v709 = v704 * lmul(v674, v687);
                v710 = v704 * lmul(v669, v687);
                v711 = v704 * lmul(v668, v687);
            }

            float v713 = sqrt(cb128_128.w * v661);
            float4 v718 = get_t3d(S_T20).SampleLevel(s1, float3(v130, v127, v713), 0.0f);
            float4 v722 = get_t3d(S_T12).SampleLevel(s1, float3(v130, v127, v713), 0.0f);
            float v726 = mad(cb128_73.z, v709, mad(cb128_73.x, v710, cb128_73.y * v711));
            float4 v727 = get_t3d(S_T18).SampleLevel(s1, float3(v130, v127, v713), 0.0f);
            float4 v731 = get_t3d(S_T22).SampleLevel(s1, float3(v130, v127, v713), 0.0f);
            float4 v735 = get_t3d(S_T19).SampleLevel(s1, float3(v130, v127, v713), 0.0f);
            float v739 = -v726;
            float v740 = mad(v739, cb128_73.y, v711);
            float v741 = mad(v739, cb128_73.x, v710);
            float v742 = mad(v739, cb128_73.z, v709);
            float v762 = max(select(0.0f < v726, 1.0f, 0.0f), saturate((1.0f - cb130_2.x) + sqrt(mad(v742, v742, mad(v741, v741, v740 * v740)))));
            float4 cb130_14 = cb_row(cb130, cb130_base, 14u);
            float4 cb130_11 = cb_row(cb130, cb130_base, 11u);
            float4 cb130_12 = cb_row(cb130, cb130_base, 12u);
            float v764 = saturate(cb130_14.x * v661);
            float v766 = cb130_11.w * (cb130_11.z - v764);
            float v772 = cb130_11.z * v764;
            float v784 = select(cb130_11.z > v764, lmul(v772, 1.0f / (v766 + v764)), mad((1.0f - cb130_11.z) * (-1.0f + v764), 1.0f / ((1.000001f - v764) - v766), 1.0f));
            float v813 = (0.0001f * mad(cb130_11.y - 1.0f, saturate(v784), 1.0f)) * mad(cb130_12.y - cb130_12.x, saturate(mad(v675, cb130_14.y, cb130_14.z)), cb130_12.x);
            float v814 = v813 * v727.x;
            float v815 = v813 * v727.y;
            float v816 = v813 * v727.z;
            float v817 = v813 * v731.x;
            float v818 = v813 * v731.y;
            float v819 = v813 * v731.z;
            float4 cb128_162 = cb_row(cb128, cb128_base, 162u);
            float v820 = (cb128_162.z * mad(mad(v722.z, v620, v718.z * v563), v762, v735.z)) * v813;
            float v822 = max(max(v814, v815), v816);
            float v823 = (cb128_162.x * mad(mad(v722.x, v620, v718.x * v563), v762, v735.x)) * v813;
            float v824 = (cb128_162.y * mad(mad(v722.y, v620, v718.y * v563), v762, v735.y)) * v813;
            float4 cb128_72 = cb_row(cb128, cb128_base, 72u);
            float v825 = cb128_72.x * v822;
            float v859 = v661 * ray_len;

            // Cloud density evaluation (4-channel coverage map t2 + profiles cb128[186..211]).
            float v1284 = v818, v1285 = v817, v1286 = v819;
            bool  v1288_pos = false;
            float v1291 = 0.0f, v1292 = 0.0f, v1293 = 0.0f;
            float v1294 = v822;
            float v1295 = 0.0f, v1296 = 0.0f, v1297 = 0.0f, v1298 = 0.0f;
            float cb128_63x = cb_row(cb128, cb128_base, 63u).x;
            if ((cb_row(cb128, cb128_base, 178u).x > v682) && (0.0f < v682))
            {
                float4 v835 = get_t3d(S_T2).SampleLevel(s2, float3(mad(cb128_63x, v663, 0.5f), mad(cb128_63x, v662, 0.5f), v682), 0.0f);
                float v1239 = 0.0f;
                if ((0.0f < v835.w) || (0.0f < v835.z) || (0.0f < v835.x) || (0.0f < v835.y))
                {
                    float v861 = saturate(32.0f * v682);
                    float v862 = v861 * v835.x;
                    float v863 = v861 * v835.y;
                    float v864 = v861 * v835.z;
                    float v865 = v861 * v835.w;
                    float4 cb128_164 = cb_row(cb128, cb128_base, 164u);
                    float v867 = saturate(mad(v859, cb128_164.x, cb128_164.y));
                    float v902 = 0.0f, v903 = 0.0f;
                    if (0.0f < v867)
                    {
                        float4 v877 = get_t3d(S_T0).SampleLevel(s3, float3(mad(cb128_164.z, v663, cb128_126.x), mad(cb128_164.z, v662, cb128_126.y), mad(cb128_164.z, v664, cb128_126.z)), 0.0f);
                        float4 cb128_163 = cb_row(cb128, cb128_base, 163u);
                        float v891 = mad(cb128_163.z, v864, mad(cb128_163.w, v865, mad(cb128_163.x, v862, cb128_163.y * v863)));
                        float v895 = lmul(v891, 1.0f / ((v862 + v863) + (v864 + v865))) * v867;
                        v902 = (-0.5f + v877.y) * v895;
                        v903 = (-0.5f + v877.x) * v895;
                    }
                    float v906 = v903 + v664;
                    float v907 = v902 + v662;
                    float v908 = v903 + v663;
                    float4 cb128_124 = cb_row(cb128, cb128_base, 124u);
                    float4 cb128_123 = cb_row(cb128, cb128_base, 123u);
                    Texture3D<float4> t0_h = get_t3d(S_T0);
                    float4 v929 = t0_h.SampleLevel(s4, float3(mad(cb128_150.y, v908, cb128_124.x), mad(cb128_150.y, v907, cb128_124.y), mad(cb128_150.y, v906, cb128_124.z)), 0.0f);
                    float4 v932 = t0_h.SampleLevel(s4, float3(mad(cb128_150.x, v908, cb128_123.x), mad(cb128_150.x, v907, cb128_123.y), mad(cb128_150.x, v906, cb128_123.z)), 0.0f);
                    float v951 = 0.5f, v952 = 0.5f;
                    if (v859 < abs(cb128_128.y))
                    {
                        float4 cb128_125 = cb_row(cb128, cb128_base, 125u);
                        float4 v946 = t0_h.SampleLevel(s4, float3(mad(cb128_150.z, v908, cb128_125.x), mad(cb128_150.z, v907, cb128_125.y), mad(cb128_150.z, v906, cb128_125.z)), 0.0f);
                        v951 = v946.x;
                        v952 = v946.y;
                    }
                    float v953 = mad(v932.x, 2.0f, -1.0f);
                    float v954 = mad(v929.x, 2.0f, -1.0f);
                    float v955 = mad(v951, 2.0f, -1.0f);
                    float v956 = mad(v932.y, 2.0f, -1.0f);
                    float v957 = mad(v929.y, 2.0f, -1.0f);
                    float v958 = mad(v952, 2.0f, -1.0f);
                    float4 cb128_149 = cb_row(cb128, cb128_base, 149u);

                    // 4 cloud channels (rows 186..190, 193..197, 200..204, 207..211)
                    float cov[4] = { v862, v863, v864, v865 };
                    [unroll] for (uint ch = 0u; ch < 4u; ch++)
                    {
                        float c_val = cov[ch];
                        if (0.0f < c_val)
                        {
                            uint r0 = 186u + ch * 7u;
                            float4 cr0 = cb_row(cb128, cb128_base, r0);
                            float4 cr1 = cb_row(cb128, cb128_base, r0 + 1u);
                            float4 cr2 = cb_row(cb128, cb128_base, r0 + 2u);
                            float4 cr3 = cb_row(cb128, cb128_base, r0 + 3u);
                            float4 cr4 = cb_row(cb128, cb128_base, r0 + 4u);
                            float t_h = saturate(mad(v682, cr2.w, cr2.z));
                            float n_xy = mad(mad(cr4.x, v956, cr3.x * v953), mad(cr1.x - cr0.x, t_h, cr0.x),
                                             mad(cr4.y, v957, cr3.y * v954) * mad(cr1.y - cr0.y, t_h, cr0.y));
                            float n_all = mad(cr4.w - cr3.w, c_val, cr3.w) + mad(mad(cr4.z, v958, cr3.z * v955), mad(cr1.z - cr0.z, t_h, cr0.z), n_xy);
                            float d_ch = max(0.0f, (mad(cr1.w - cr0.w, t_h, cr0.w) * saturate(cr2.x * c_val)) * n_all);
                            v1239 = max(v1239, mad(cb128_149.w - cb128_149.z, saturate(mad(abs(c_val - d_ch), cb128_149.y, cb128_149.x)), cb128_149.z) * d_ch);
                        }
                    }
                }
                float v1240 = saturate(v1239);
                float4 cb128_53 = cb_row(cb128, cb128_base, 53u);
                float4 cb128_59 = cb_row(cb128, cb128_base, 59u);
                float4 cb128_41 = cb_row(cb128, cb128_base, 41u);
                float v1257 = cb128_53.x * v1240;
                float v1258 = cb128_53.y * v1240;
                float v1259 = cb128_53.z * v1240;
                float v1264 = max(max(v1257, v1258), v1259);
                v1284 = mad(cb128_59.y, v1240, v818);
                v1285 = mad(cb128_59.x, v1240, v817);
                v1286 = mad(cb128_59.z, v1240, v819);
                v1288_pos = (v1264 != 0.0f) && (dot(cb128_59.xyz, cb128_59.xyz) > 0.0f);
                v1291 = v1259;
                v1292 = v1258;
                v1293 = v1257;
                v1294 = v1264 + v822;
                v1295 = cb128_41.z * v1264;
                v1296 = cb128_41.x * v1264;
                v1297 = cb128_41.y * v1264;
                v1298 = v1240;
            }

            // Height fog evaluation (t8 height map).
            float v1416 = v649;
            float v1417 = v1284, v1418 = v1285, v1419 = v1286;
            float v1420 = 0.0f, v1421 = 1.0f, v1422 = 0.0f, v1423 = 0.0f;
            float v1424 = 0.0f, v1425 = 0.0f, v1426 = 0.0f;
            float v1427 = v1295, v1428 = v1296, v1429 = v1297;
            if (mk_f(K_RS128_1756) > v664)
            {
                float4 cb128_164 = cb_row(cb128, cb128_base, 164u);
                float v1314 = cb_row(cb128, cb128_base, 123u).w * saturate(mad(v661, cb128_164.x, cb128_164.y));
                float v1337 = 0.0f, v1338 = 0.0f;
                if (0.0f < v1314)
                {
                    float cb128_165z = cb_row(cb128, cb128_base, 165u).z;
                    float4 cb128_127 = cb_row(cb128, cb128_base, 127u);
                    float4 v1329 = get_t3d(S_T0).SampleLevel(s3, float3(mad(cb128_165z, v663, cb128_127.x), mad(cb128_165z, v662, cb128_127.y), mad(cb128_165z, v664, cb128_127.z)), 0.0f);
                    v1337 = (-0.5f + v1329.x) * v1314;
                    v1338 = (-0.5f + v1329.y) * v1314;
                }
                float v1341 = v1337 + v664;
                float4 cb128_33 = cb_row(cb128, cb128_base, 33u);
                float4 cb128_34 = cb_row(cb128, cb128_base, 34u);
                float4 v1365 = get_t2d(S_T8).SampleLevel(s5, float2(mad(cb128_33.x, v1337 + v663, cb128_34.x), mad(v1338 + v662, -cb128_33.y, 1.0f - cb128_34.y)), 0.0f);
                float v1372 = v1365.x - v1341;
                v1421 = select(v664 < (v1365.y - cb_row(cb128, cb128_base, 179u).x), 0.0f, 1.0f);
                float v1382 = saturate(lmul(v1372, mk_f(K_INV_167W))) * v1365.z;
                v1416 = select(mk_f(K_RS132_56) < v632, select((v1341 < v1365.y) && (0.0f < v1365.y), 1.0f, 0.0f), v649);
                if (0.0f < v1382)
                {
                    float4 cb128_51 = cb_row(cb128, cb128_base, 51u);
                    float4 cb128_57 = cb_row(cb128, cb128_base, 57u);
                    float4 cb128_45 = cb_row(cb128, cb128_base, 45u);
                    float4 cb128_39 = cb_row(cb128, cb128_base, 39u);
                    float v1402 = cb128_51.x * v1382;
                    float v1403 = cb128_51.y * v1382;
                    float v1404 = cb128_51.z * v1382;
                    float v1409 = max(max(v1402, v1403), v1404);
                    v1417 = mad(cb128_57.y, v1382, v1284);
                    v1418 = mad(cb128_57.x, v1382, v1285);
                    v1419 = mad(cb128_57.z, v1382, v1286);
                    v1420 = v1404;
                    v1422 = v1403;
                    v1423 = v1402;
                    v1424 = cb128_45.y * v1409;
                    v1425 = cb128_45.x * v1409;
                    v1426 = v1409;
                    v1427 = mad(cb128_39.z, v1409, v1295);
                    v1428 = mad(cb128_39.x, v1409, v1296);
                    v1429 = mad(cb128_39.y, v1409, v1297);
                }
            }

#if GATHER_BIT2
            // Bit-2 atmospheric / volumetric term (table0 entry 32 [s3], t4 [s4], table0 entry 90 [s6]).
            {
                float b2_ht = saturate(mad(-v675_h, mk_f(K_INV_62X), 1.0f));
                float4 cb128_132 = cb_row(cb128, cb128_base, 132u);
                float b2_py = mad(cb128_132.w, b2_ht, v662);
                float b2_px = mad(cb128_132.z, b2_ht, v663);
                float b2_m = get_t2d(S_TB2_MASK).SampleLevel(s3, float2(mad(b2_px, cb128_63x, 0.5f), mad(b2_py, cb128_63x, 0.5f)), 0.0f).x;
                float b2_dens = 0.0f;
                float b2_raw = 0.0f;
                if (b2_m != 0.0f)
                {
                    float cb128_131w = cb_row(cb128, cb128_base, 131u).w;
                    float4 cb128_133 = cb_row(cb128, cb128_base, 133u);
                    float n3 = get_t3d(S_T4).SampleLevel(s4, float3(
                        lmul(0.002f, cb128_133.x + b2_px),
                        lmul(0.002f, cb128_133.y + b2_py),
                        lmul(0.001f, cb128_133.z + v664)), 0.0f).x;
                    float cb128_169w = cb_row(cb128, cb128_base, 169u).w;
                    float b2_fade_h = saturate(mad(20.0f, -(v682 - (-0.05f + cb128_131w)), 1.0f));
                    float b2_mw = lmul(b2_fade_h, b2_m);
                    float b2_erode = saturate(4.0f * (-0.75f + n3));
                    b2_raw = lmul(cb128_169w, b2_mw);
                    b2_dens = max(0.0f, mad(b2_mw, cb128_169w, -b2_erode));
                }
                float4 cb128_46 = cb_row(cb128, cb128_base, 46u);
                float b2_nx = cb128_46.x;
                float b2_ny = cb128_46.y;
                if (0.0f < b2_raw)
                {
                    float4 cb128_171 = cb_row(cb128, cb128_base, 171u);
                    if (0.0f < cb128_171.x)
                    {
                        float b2_u = mad(mk_f(K_B2_S148), v663, mk_f(K_B2_S160));
                        float b2_v = mad(mk_f(K_B2_S152), v662, mk_f(K_B2_S164));
                        float b2_edge = saturate(-4.0f * (-0.5f + max(abs(b2_u - 0.5f), abs(b2_v - 0.5f))));
                        if (0.0f < b2_edge)
                        {
                            float b2_dz = v664 - get_t2d(S_TB2_HEIGHT).SampleLevel(s6, float2(b2_u, b2_v), 0.0f).x;
                            if (0.0f < b2_dz)
                            {
                                float inv_neg = 1.0f / (-cb128_171.x);
                                uint inv_bits = asuint(inv_neg);
                                inv_neg = asfloat(select(isinf(inv_neg), inv_bits & 0x7fffffffu, inv_bits));
                                float b2_t = saturate(inv_neg * (b2_dz - cb128_171.x));
                                float b2_ew = lmul(lmul(b2_edge, b2_raw), b2_t);
                                float b2_ns = mad(lmul(-0.25f, b2_edge), b2_t, 1.25f);
                                b2_dens = mad(cb128_171.y, b2_ew, b2_dens);
                                b2_nx = lmul(b2_nx, b2_ns);
                                b2_ny = lmul(b2_ny, b2_ns);
                            }
                        }
                    }
                }
                float4 cb128_52 = cb_row(cb128, cb128_base, 52u);
                float4 cb128_58 = cb_row(cb128, cb128_base, 58u);
                float4 cb128_40 = cb_row(cb128, cb128_base, 40u);
                float b2_sr = lmul(cb128_52.x, b2_dens);
                float b2_sg = lmul(cb128_52.y, b2_dens);
                float b2_sb = lmul(cb128_52.z, b2_dens);
                float b2_ext = max(max(b2_sr, b2_sg), b2_sb);
                float b2_dfade = saturate(mad(v661, cb_row(cb128, cb128_base, 164u).w, cb_row(cb128, cb128_base, 165u).x));
                v1423 = mad(cb128_52.x, b2_dens, v1423);
                v1422 = mad(cb128_52.y, b2_dens, v1422);
                v1420 = mad(cb128_52.z, b2_dens, v1420);
                v1418 = mad(cb128_58.x, b2_dens, v1418);
                v1417 = mad(cb128_58.y, b2_dens, v1417);
                v1419 = mad(cb128_58.z, b2_dens, v1419);
                v1426 = b2_ext + v1426;
                v1429 = mad(cb128_40.y, b2_ext, v1429);
                v1427 = mad(cb128_40.z, b2_ext, v1427);
                v1425 = mad(b2_ext, b2_nx, v1425);
                v1424 = mad(b2_ext, b2_ny, v1424);
                v1428 = mad(cb128_40.x, lmul(b2_dfade, b2_ext), v1428);
            }
#endif

            float v1430 = v1426 + v1294;
            float v1431 = mad(cb128_72.y, v1426, v825);
            float4 cb128_32 = cb_row(cb128, cb128_base, 32u);
            float v1437 = cb128_32.w * v1426;

            float lf_shadow_scale = 1.0f;
            float lf_tint_blend = 0.0f;

#if GATHER_HAS_LOCAL_VOLUMES
            // Bit-0 local fog volumes cluster loop (requires [WaveSize(32)] so both WaveActiveBitOr
            // unions cover the full 8x4 group; wave-invariant degenerate zero-exp guard preserved).
            float lf_sum_ext_w = v1430;
            float lf_step_t = saturate((v661 - mk_f(K_CB132_1_X)) * lf_inv_span);
            if (lf_step_t < asfloat(0x3f800001u))
            {
                uint lf_slice = (uint)(32.0f * lf_step_t);
                uint lf_slice6 = lf_slice * 6u;
                Texture3D<uint4> t_clust = get_t3du(S_TB0_CLUST);
                uint bkt_mask = WaveActiveBitOr(
                    t_clust.Load(int4(frox_cx, frox_cy, lf_slice6 + 5u, 0)).x) & 0x1fu;
                if (bkt_mask != 0u)
                {
                    uint bkt_lo = firstbitlow(bkt_mask);
                    uint bkt_hi = firstbithigh(bkt_mask);
                    if (bkt_lo <= bkt_hi)
                    {
                        float pos_x = cb131_12.x + v663;
                        float pos_y = cb131_12.y + v662;
                        float pos_z = cb131_12.z + v664;
                        Buffer<float4> t_col = get_buf(S_TB0_COLORS);
                        uint outer_guard = 0u;
                        uint cur_bkt = bkt_lo;
                        [loop] for (;;)
                        {
                            uint bkt_u = WaveReadLaneFirst(cur_bkt);
                            uint lane_vol_mask = t_clust.Load(int4(frox_cx, frox_cy, bkt_u + lf_slice6, 0)).x;
                            uint wave_vol_mask = WaveActiveBitOr(lane_vol_mask);
                            if (wave_vol_mask != 0u)
                            {
                                uint inner_guard = 0u;
                                uint rem_mask = wave_vol_mask;
                                [loop] for (;;)
                                {
                                    uint cur_mask = WaveReadLaneFirst(rem_mask);
                                    uint bit_idx = firstbitlow(cur_mask);
                                    uint vol_bit = 1u << (bit_idx & 31u);
                                    uint vol_id = (bkt_u << 5u) + bit_idx;
                                    uint col_idx = vol_id << 1u;
                                    float3 col_s = t_col.Load(min(col_idx, 0x7ffffffu)).xyz;
                                    float3 col_e = t_col.Load(min(col_idx | 1u, 0x7ffffffu)).xyz;

                                    uint vbase = vol_id * 9u;
                                    uint off_r2 = (vbase + 2u) << 4u;
                                    uint off_r7 = (vbase + 7u) << 4u;
                                    uint4 r2 = cb_u4(cb132, cb132_base, off_r2);
                                    uint4 r3 = cb_u4(cb132, cb132_base, off_r2 + 16u);
                                    float4 r7  = asfloat(cb_u4(cb132, cb132_base, off_r7));
                                    float4 r8  = asfloat(cb_u4(cb132, cb132_base, off_r7 + 16u));
                                    float4 r9  = asfloat(cb_u4(cb132, cb132_base, off_r7 + 32u));
                                    float4 r10 = asfloat(cb_u4(cb132, cb132_base, off_r7 + 48u));

                                    float dx = pos_x - asfloat(r2.x);
                                    float dy = pos_y - asfloat(r2.y);
                                    float dz = pos_z - asfloat(r2.z);

                                    float lx = mad(r9.x, dz, mad(r8.x, dy, lmul(r7.x, dx)));
                                    float ly = mad(r9.y, dz, mad(r8.y, dy, lmul(r7.y, dx)));
                                    float lz = mad(r9.z, dz, mad(r8.z, dy, lmul(r7.z, dx)));

                                    float qa = r10.z;
                                    float qa_safe = (qa != 0.0f) ? qa : 0.0001f;
                                    float inv_2qa = 1.0f / (qa_safe + qa_safe);
                                    float q_b = mad(-qa, ly, mad(r10.y, lz, 1.0f));
                                    float q_disc = mad(qa_safe, lmul(4.0f, ly), q_b * q_b);
                                    float q_t = lmul(sqrt(q_disc) - q_b, inv_2qa);
                                    float q_u = lmul(lz, 1.0f / mad(q_t, qa, 1.0f));
                                    float q_v = lmul(lx, 1.0f / mad(r10.x, q_u, mad(q_t, r10.w, 1.0f)));

                                    float dist_x, dist_y, dist_z;
                                    if (((r3.w >> 2u) & 1u) == 1u)
                                    {
                                        dist_x = abs(q_v);
                                        dist_y = abs(q_t);
                                        dist_z = abs(q_u);
                                    }
                                    else
                                    {
                                        float el = sqrt(mad(q_v, q_v, mad(q_u, q_u, q_t * q_t)));
                                        dist_x = el;
                                        dist_y = el;
                                        dist_z = el;
                                    }

                                    float sx = saturate(mad(r7.w, -dist_x, r7.w));
                                    float sy = saturate(mad(r8.w, -dist_y, r8.w));
                                    float sz = saturate(mad(r9.w, -dist_z, r9.w));
                                    float exp_x = f16tof32(r2.w >> 16u);
                                    float exp_y = f16tof32(r2.w & 0xffffu);
                                    float exp_z = f16tof32(r3.w >> 16u);
                                    float ax = saturate(exp2(lmul(exp_x, log2(sx))));
                                    float ay = saturate(exp2(lmul(exp_y, log2(sy))));
                                    float az = saturate(exp2(lmul(exp_z, log2(sz))));
                                    uint alpha_word = cb_u1(cb132, cb132_base, ((vbase + 6u) << 4u) | 12u);
                                    float lf_alpha = lmul((float)(alpha_word & 255u), lmul(lmul(ax * (1.0f / 255.0f), ay), az));
                                    // Wave-size-invariant guard for degenerate all-zero-exponent constant-fill volumes.
                                    if ((exp_x == 0.0f) && (exp_y == 0.0f) && (exp_z == 0.0f) && ((lane_vol_mask & vol_bit) == 0u))
                                    {
                                        lf_alpha = 0.0f;
                                    }

                                    float n_bias  = f16tof32(r3.y & 0xffffu);
                                    float n_scale = f16tof32(r3.y >> 16u);
                                    uint off_r4 = (vbase + 4u) << 4u;
                                    float lf_w = lf_alpha;
                                    if ((n_bias != 0.0f) && (n_scale < 10000.0f))
                                    {
                                        uint4 r4 = cb_u4(cb132, cb132_base, off_r4);
                                        float3 nuv = float3(
                                            mad(f16tof32(r4.x >> 16u), q_v, f16tof32(r4.x & 0xffffu)),
                                            mad(f16tof32(r4.w >> 16u), q_t, f16tof32(r4.y >> 16u)),
                                            mad(f16tof32(r4.w & 0xffffu), q_u, f16tof32(r4.y & 0xffffu)));
                                        float nv = get_t3d(S_T4).SampleLevel(s4, nuv, 0.0f).x;
                                        float thr = saturate(mad(nv, n_scale, n_bias));
                                        float inv_thr = 1.0f / thr;
                                        uint it_bits = asuint(inv_thr);
                                        inv_thr = asfloat(select(isinf(inv_thr), it_bits & 0x7fffffffu, it_bits));
                                        lf_w = saturate(inv_thr * ((lf_alpha - 1.0f) + thr));
                                    }

                                    float3 vs = float3(lmul(col_s.x, lf_w), lmul(col_s.y, lf_w), lmul(col_s.z, lf_w));
                                    float3 ve = float3(lmul(col_e.x, lf_w), lmul(col_e.y, lf_w), lmul(col_e.z, lf_w));
                                    float vol_ext   = max(max(vs.x, vs.y), vs.z);
                                    float vol_shw   = lmul(f16tof32(r3.x & 0xffffu), vol_ext);
                                    float vol_aniso = lmul(f16tof32(r3.z >> 16u), vol_ext);
                                    float vol_nx    = lmul((float)(r3.z & 255u) * (1.0f / 255.0f), vol_ext);
                                    float vol_ny    = lmul((float)((r3.z >> 8u) & 255u) * (1.0f / 255.0f), vol_ext);

                                    uint r4z = cb_u1(cb132, cb132_base, off_r4 + 8u);
                                    uint r5w = cb_u1(cb132, cb132_base, ((vbase + 5u) << 4u) | 12u);
                                    float vol_n_amp = lmul(f16tof32(r4z & 0xffffu), vol_ext);
                                    float vol_p0    = lmul(f16tof32(r5w & 0xffffu), vol_ext);
                                    float vol_p1    = lmul(f16tof32(r5w >> 16u), vol_ext);
                                    float tint_tgt  = (float)((r3.w >> 3u) & 31u) * (1.0f / 31.0f);
                                    float tint_wt   = (float)((r3.w >> 8u) & 31u) * (1.0f / 31.0f);

                                    if ((r3.w & 3u) == 0u)
                                    {
                                        v1418 += ve.x; v1417 += ve.y; v1419 += ve.z;
                                        v1423 += vs.x; v1422 += vs.y; v1420 += vs.z;
                                        v1431 += vol_aniso;
                                        v1428 += vol_nx; v1429 += vol_ny;
                                        v1424 += vol_p0; v1425 += vol_p1;
                                        v1437 += vol_n_amp;
                                        v1430 += vol_ext;
                                        lf_sum_ext_w += vol_shw;
                                    }
                                    else
                                    {
                                        float omt = 1.0f - lf_alpha;
                                        v814 = lmul(omt, v814); v815 = lmul(omt, v815); v816 = lmul(omt, v816);
                                        v1293 = lmul(omt, v1293); v1292 = lmul(omt, v1292); v1291 = lmul(omt, v1291);
                                        v1427 = lmul(omt, v1427);
                                        v1418 += lmul(ve.x - v1418, lf_alpha);
                                        v1417 += lmul(ve.y - v1417, lf_alpha);
                                        v1419 += lmul(ve.z - v1419, lf_alpha);
                                        v1423 += lmul(vs.x - v1423, lf_alpha);
                                        v1422 += lmul(vs.y - v1422, lf_alpha);
                                        v1420 += lmul(vs.z - v1420, lf_alpha);
                                        v1431 += lmul(vol_aniso - v1431, lf_alpha);
                                        v1428 += lmul(vol_nx - v1428, lf_alpha);
                                        v1429 += lmul(vol_ny - v1429, lf_alpha);
                                        v1424 += lmul(vol_p0 - v1424, lf_alpha);
                                        v1425 += lmul(vol_p1 - v1425, lf_alpha);
                                        v1437 += lmul(vol_n_amp - v1437, lf_alpha);
                                        v1430 += lmul(vol_ext - v1430, lf_alpha);
                                        lf_sum_ext_w += lmul(vol_shw - lf_sum_ext_w, lf_alpha);
                                    }
                                    lf_tint_blend = mad(mad(tint_wt, lf_tint_blend - tint_tgt, tint_tgt - lf_tint_blend), lf_alpha, lf_tint_blend);

                                    rem_mask = cur_mask ^ vol_bit;
                                    inner_guard += 1u;
                                    if ((cur_mask == vol_bit) || (inner_guard >= 4096u))
                                    {
                                        break;
                                    }
                                }
                            }
                            cur_bkt = bkt_u + 1u;
                            outer_guard += 1u;
                            if ((cur_bkt > bkt_hi) || (outer_guard >= 4096u))
                            {
                                break;
                            }
                        }
                    }
                }
            }
            if (0.0f < v1430)
            {
                lf_shadow_scale = lmul(1.0f / v1430, lf_sum_ext_w);
            }
#endif

            float inv_ext = (0.0f < v1430) ? (1.0f / v1430) : 1.0f;
            float v1443 = lmul(inv_ext, v1431);
            float v1452 = lmul(inv_ext, v1437);
            float v1456 = lmul(inv_ext, v1425);
            float v1460 = lmul(inv_ext, v1424);
            float v1464 = lmul(inv_ext, v1428);
            float v1468 = lmul(inv_ext, v1429);
            float v1472 = lmul(inv_ext, v1427);
            float4 cb128_31 = cb_row(cb128, cb128_base, 31u);
            float v1474 = saturate(mad(cb128_31.x, v632, cb128_31.y));

            float v1647 = v1417, v1648 = v1418, v1649 = v1419;
            float v1650 = v1420, v1651 = v1422, v1652 = v1423;
            if ((1.0f > v1474) && (v1460 != 0.0f) && (v1456 != 0.0f))
            {
                float4 cb128_30 = cb_row(cb128, cb128_base, 30u);
                float v1498 = cb128_30.z * v663;
                uint  v1499 = asuint(cb128_31.z) * 3u;
                float v1500 = cb128_30.z * v662;
                float v1502 = cb128_30.w * v664;
                float v1509 = cb128_32.x * v1452;
                float v1517 = cb128_31.w;
                float v1518 = v1517 - 1.0f;
                float v1520 = cb128_32.y * v1452;
                float v1527 = cb128_32.z * v1452;
                Texture3D<float4> t4_h = get_t3d(S_T4);
                float4 v1622 = t4_h.SampleLevel(s4, float3(
                    mad(asfloat(load_k_code(v1499 + 4u)), v1452, mad(v1498, 4.0f, -(v1517 * v1509))),
                    mad(asfloat(load_k_code(v1499 + 5u)), v1452, mad(v1500, 4.0f, -(v1517 * v1520))),
                    mad(asfloat(load_k_code(v1499 + 6u)), v1452, mad(v1502, 4.0f, -(v1517 * v1527)))), 0.0f);
                float4 v1624 = t4_h.SampleLevel(s4, float3(
                    mad(asfloat(load_k_code(v1499 + 7u)), v1452, mad(v1498, 4.0f, -(v1518 * v1509))),
                    mad(asfloat(load_k_code(v1499 + 8u)), v1452, mad(v1500, 4.0f, -(v1518 * v1520))),
                    mad(asfloat(load_k_code(v1499 + 9u)), v1452, mad(v1502, 4.0f, -(v1518 * v1527)))), 0.0f);
                float v1628 = mad(v1517, v1624.x - v1622.x, v1622.x - v1456);
                float v1632 = saturate(lmul(v1628, 1.0f / v1460));
                float v1633 = v1632 * v1632;
                float v1634 = mad(-2.0f, v1632, 3.0f);
                float v1638 = mad(mad(-v1633, v1634, 1.0f), v1474, v1633 * v1634);
                v1647 = v1638 * v1417;
                v1648 = v1638 * v1418;
                v1649 = v1638 * v1419;
                v1650 = v1638 * v1420;
                v1651 = v1638 * v1422;
                v1652 = v1638 * v1423;
            }

            // Cloud shadow map (t14).
            float4 cb129_33 = cb_row(cb129, cb129_base, 33u);
            float4 cb129_34 = cb_row(cb129, cb129_base, 34u);
            float4 cb129_35 = cb_row(cb129, cb129_base, 35u);
            float v1680 = cb129_33.w + mad(cb129_33.z, v1655, mad(cb129_33.y, v1654, cb129_33.x * v1653));
            float v1681 = cb129_34.w + mad(cb129_34.z, v1655, mad(cb129_34.y, v1654, cb129_34.x * v1653));
            float v1682 = cb129_35.w + mad(cb129_35.z, v1655, mad(cb129_35.y, v1654, cb129_35.x * v1653));
            float v1683 = mad(v1680, 2.0f, -1.0f);
            float v1685 = mad(v1681, 2.0f, -1.0f);
            float v1707 = 1.0f, v1708 = 0.0f, v1709 = 0.0f, v1710 = 0.0f;
            if (!((abs(v1685) > 1.0f) || (abs(v1683) > 1.0f)))
            {
                float4 v1695 = get_t2d(S_T14).SampleLevel(s0, float2(v1680, v1681), 1.0f);
                v1707 = saturate(10.0f * (-0.9f + max(abs(v1683), abs(v1685))));
                v1708 = v1695.x;
                v1709 = v1695.y;
                v1710 = v1695.z;
            }
            float4 cb128_68 = cb_row(cb128, cb128_base, 68u);
            float4 cb128_185 = cb_row(cb128, cb128_base, 185u);
            float v1725 = cb128_68.y + exp2(-1.442695f * min(v1710, max(0.0f, mad(v1709, v1682, -v1708))));
            float v1729 = saturate(v1725);
            float v1732 = lmul(saturate(mad(v632, cb128_185.z, cb128_185.w)), lf_shadow_scale);
            float v1735 = saturate(1.0f - v1725) * v1707;
            float v1736 = mad(cb128_68.z - v1729, v1707, v1729);

            // Cascaded sun shadow (cb129[0..16], PCF on t1 with s7).
            bool shadow_off = (asuint(cb_row(cb129, cb129_base, 3u).w) == 0u);
            float sh_r = 1.0f, sh_g = 1.0f, sh_b = 1.0f;
            float sh2_r = v1732, sh2_g = v1732, sh2_b = v1732;
            if (!shadow_off)
            {
                if (cb128_160.z > v660)
                {
                    uint r_cascade0_on = mk_u(K_CASCADE0_ON);
                    bool r_check_cascade_z = (asuint(cb_row(cb129, cb129_base, 28u).y) != 0u);
                    float v1762 = 0.5f - (cb_row(cb129, cb129_base, 23u).z * 2.0f);
                    float v1764 = mad(v476, -mk_f(K_RS133_272_Z), mad(v475, -mk_f(K_RS133_272_X), v474 * -mk_f(K_RS133_272_Y)));
                    float v1780 = cb_row(cb128, cb128_base, 178u).y - 2.0f;
                    float v1782 = saturate(mad(-0.31830987f, mad(mad(v1764 * v1764, -0.698131f, -0.872664f), v1764, 1.5707964f), 1.0f));
                    float4 c129_0 = cb_row(cb129, cb129_base, 0u);
                    float4 c129_1 = cb_row(cb129, cb129_base, 1u);
                    float4 c129_2 = cb_row(cb129, cb129_base, 2u);
                    float v1800 = mad(c129_2.x, v1655, mad(c129_1.x, v1654, c129_0.x * v1653));
                    float v1801 = mad(c129_2.y, v1655, mad(c129_1.y, v1654, c129_0.y * v1653));
                    float v1802 = mad(c129_2.z, v1655, mad(c129_1.z, v1654, c129_0.z * v1653));
                    float v1805 = max(1.0f, round(mad(mad(-v1782, v1780, -1.0f), saturate(0.071428575f * (-16.0f + v632)), mad(v1782, v1780, 2.0f))));
                    float4 c129_9  = cb_row(cb129, cb129_base,  9u), c129_13 = cb_row(cb129, cb129_base, 13u);
                    float4 c129_10 = cb_row(cb129, cb129_base, 10u), c129_14 = cb_row(cb129, cb129_base, 14u);
                    float4 c129_11 = cb_row(cb129, cb129_base, 11u), c129_15 = cb_row(cb129, cb129_base, 15u);
                    float4 c129_12 = cb_row(cb129, cb129_base, 12u), c129_16 = cb_row(cb129, cb129_base, 16u);
                    float v1806 = mad(c129_9.x,  v1800, c129_13.x), v1808 = mad(c129_9.y,  v1801, c129_13.y), v1809 = mad(c129_9.z,  v1802, c129_13.z);
                    float v1824f = cascade_metric(v1806, v1808, v1809, r_check_cascade_z);
                    uint v1841 = select(v1762 > v1824f, r_cascade0_on, 8u);
                    float v1850 = mad(c129_10.x, v1800, c129_14.x), v1852 = mad(c129_10.y, v1801, c129_14.y), v1853 = mad(c129_10.z, v1802, c129_14.z);
                    float v1868f = cascade_metric(v1850, v1852, v1853, r_check_cascade_z);
                    uint v1880 = select(v1762 > v1868f, 2u | v1841, v1841);
                    float v1881 = mad(c129_11.x, v1800, c129_15.x), v1883 = mad(c129_11.y, v1801, c129_15.y), v1884 = mad(c129_11.z, v1802, c129_15.z);
                    float v1899f = cascade_metric(v1881, v1883, v1884, r_check_cascade_z);
                    uint v1911 = select(v1762 > v1899f, 4u | v1880, v1880);
                    float v1913 = mad(c129_12.x, v1800, c129_16.x), v1912 = mad(c129_12.y, v1801, c129_16.y), v1915 = mad(c129_12.z, v1802, c129_16.z);
                    float v1930f = cascade_metric(v1913, v1912, v1915, r_check_cascade_z);
                    uint v1931 = firstbitlow(v1911);
                    bool v1932 = (1u == v1931), v1933 = (2u == v1931), v1934 = (3u == v1931);
                    float v1944f = select(v1934, v1913, select(v1933, v1881, select(v1932, v1850, v1806)));
                    float v1945  = select(v1934, v1915, select(v1933, v1884, select(v1932, v1853, v1809)));
                    float v1948  = 0.5f + v1944f;
                    float v1949  = 0.25f * ((0.5f + (float)asint(v1931)) + select(v1934, v1912, select(v1933, v1883, select(v1932, v1852, v1808))));
                    Texture2D<float4> t1_h = get_t2d(S_T1);
                    if (1.0f < v1805)
                    {
                        float v1961 = v659 + v632;
                        float v1965 = 1.0f / v1805;
                        float v1968 = v632 * v154, v1970 = v632 * v155, v1978 = v632 * v156;
                        float v1971 = v1961 * v154, v1972 = v1961 * v155, v1977 = v1961 * v156;
                        float v1979 = v452 * v1965;
                        float v1992 = mad(c129_2.x, v1978, mad(c129_1.x, v1970, c129_0.x * v1968));
                        float v1993 = mad(c129_2.y, v1978, mad(c129_1.y, v1970, c129_0.y * v1968));
                        float v1996 = mad(c129_2.z, v1978, mad(c129_1.z, v1970, c129_0.z * v1968));
                        float v1999 = mad(c129_2.y, v1977, mad(c129_1.y, v1972, c129_0.y * v1971)) - v1993;
                        float v2001 = mad(c129_2.x, v1977, mad(c129_1.x, v1972, c129_0.x * v1971)) - v1992;
                        float v2002 = mad(c129_2.z, v1977, mad(c129_1.z, v1972, c129_0.z * v1971)) - v1996;
                        float v2004 = (-1.0f + v452) + v1805;
                        float v2005 = mad(v1979, v1999, v1993);
                        float v2007 = mad(v1979, v2001, v1992);
                        float v2008 = v2004 * v1965;
                        float v2009 = mad(v1979, v2002, v1996);
                        float v2014 = mad(v2008, v2001, v1992);
                        float v2015 = mad(v2008, v1999, v1993);
                        float v2016 = mad(v2008, v2002, v1996);

                        float v2011 = mad(c129_9.x,  v2007, c129_13.x), v2013 = mad(c129_9.y,  v2005, c129_13.y), v2018 = mad(c129_9.z,  v2009, c129_13.z);
                        float v2031 = cascade_metric(v2011, v2013, v2018, r_check_cascade_z);
                        uint  v2043 = select(v1762 > v2031, r_cascade0_on, 8u);
                        float v2052 = mad(c129_10.x, v2007, c129_14.x), v2053 = mad(c129_10.y, v2005, c129_14.y), v2054 = mad(c129_10.z, v2009, c129_14.z);
                        float v2067 = cascade_metric(v2052, v2053, v2054, r_check_cascade_z);
                        uint  v2078 = select(v1762 > v2067, 2u | v2043, v2043);
                        float v2079 = mad(c129_11.x, v2007, c129_15.x), v2080 = mad(c129_11.y, v2005, c129_15.y), v2081 = mad(c129_11.z, v2009, c129_15.z);
                        float v2094 = cascade_metric(v2079, v2080, v2081, r_check_cascade_z);
                        uint  v2105 = select(v1762 > v2094, 4u | v2078, v2078);
                        float v2106 = mad(c129_12.x, v2007, c129_16.x), v2107 = mad(c129_12.y, v2005, c129_16.y), v2108 = mad(c129_12.z, v2009, c129_16.z);
                        float v2121 = cascade_metric(v2106, v2107, v2108, r_check_cascade_z);
                        uint  v2122 = firstbitlow(v2105);
                        bool  v2127 = (1u == v2122), v2128 = (2u == v2122), v2129 = (3u == v2122);
                        float v2142 = (0.5f + (float)asint(v2122)) + select(v2129, v2107, select(v2128, v2080, select(v2127, v2053, v2013)));
                        float v2143 = select(v2129, v2108, select(v2128, v2081, select(v2127, v2054, v2018)));
                        float v2145 = 0.5f + select(v2129, v2106, select(v2128, v2079, select(v2127, v2052, v2011)));
                        float v2149 = 0.25f * v2142;

                        float v2140 = mad(c129_9.x,  v2014, c129_13.x), v2141 = mad(c129_9.y,  v2015, c129_13.y), v2144 = mad(c129_9.z,  v2016, c129_13.z);
                        float v2159 = cascade_metric(v2140, v2141, v2144, r_check_cascade_z);
                        uint  v2171 = select(v1762 > v2159, r_cascade0_on, 8u);
                        float v2180 = mad(c129_10.x, v2014, c129_14.x), v2181 = mad(c129_10.y, v2015, c129_14.y), v2182 = mad(c129_10.z, v2016, c129_14.z);
                        float v2195 = cascade_metric(v2180, v2181, v2182, r_check_cascade_z);
                        uint  v2206 = select(v1762 > v2195, 2u | v2171, v2171);
                        float v2207 = mad(c129_11.x, v2014, c129_15.x), v2208 = mad(c129_11.y, v2015, c129_15.y), v2209 = mad(c129_11.z, v2016, c129_15.z);
                        float v2222 = cascade_metric(v2207, v2208, v2209, r_check_cascade_z);
                        uint  v2236 = firstbitlow(select(v1762 > v2222, 4u | v2206, v2206));
                        bool  v2237 = (1u == v2236), v2238 = (2u == v2236), v2239 = (3u == v2236);
                        float v2252 = select(v2239, mad(c129_12.x, v2014, c129_16.x), select(v2238, v2207, select(v2237, v2180, v2140)));
                        float v2253 = (0.5f + (float)asint(v2236)) + select(v2239, mad(c129_12.y, v2015, c129_16.y), select(v2238, v2208, select(v2237, v2181, v2141)));
                        float v2254 = select(v2239, mad(c129_12.z, v2016, c129_16.z), select(v2238, v2209, select(v2237, v2182, v2144)));
                        float v2255 = 0.5f + v2252;
                        float v2256 = 0.25f * v2253;
                        bool  v2257 = (0.0f > v2143) || (1.0f < v2143);
                        if ((abs(select(v2257, v2252, select(v2129, v2121, select(v2128, v2094, select(v2127, v2067, v2031))))) <= 0.5f) && !v2257)
                        {
                            float4 v2270 = get_t2d(S_T5).SampleLevel(s6, float2(v1948, v1949), 0.0f);
                            float v2280 = 1.0f, v2281 = 1.0f, v2282 = 1.0f;
                            if (v2270.x < v1945)
                            {
                                float4 v2275 = get_t2d(S_T3).SampleLevel(s0, float2(v1948, v1949), 0.0f);
                                v2280 = v2275.x; v2281 = v2275.y; v2282 = v2275.z;
                            }
                            float v2283 = -1.0f + v1805;
                            bool  v2284 = 1.0f < v2283;
                            float v2294 = v2284 ? (1.0f / v2283) : 0.0f;
                            float acc = t1_h.SampleCmpLevelZero(s7, float2(v2145, v2149), v2143);
                            if (v2122 == v2236)
                            {
                                if (v2284)
                                {
                                    float d_u = v2255 - v2145;
                                    float d_v = 0.25f * (v2253 - v2142);
                                    float d_z = v2254 - v2143;
                                    uint  g_cnt = 0u;
                                    float step_i = 1.0f;
                                    [loop] for (;;)
                                    {
                                        float frac_t = step_i * v2294;
                                        step_i += 1.0f;
                                        acc += t1_h.SampleCmpLevelZero(s7, float2(mad(frac_t, d_u, v2145), mad(d_v, frac_t, v2149)), mad(frac_t, d_z, v2143));
                                        if (step_i >= v2283) break;
                                        g_cnt += 1u;
                                        if (g_cnt >= 4096u) return;
                                    }
                                }
                            }
                            else if (v2284)
                            {
                                float v2351 = (v2004 - v452) * v1965;
                                float step_dx = v2001 * v2351, step_dy = v1999 * v2351, step_dz = v2002 * v2351;
                                uint  g_cnt = 0u;
                                float step_i = 1.0f;
                                [loop] for (;;)
                                {
                                    float frac_t = step_i * v2294;
                                    float sx = mad(frac_t, step_dx, v2007);
                                    float sy = mad(frac_t, step_dy, v2005);
                                    float sz = mad(frac_t, step_dz, v2009);
                                    float cx0 = mad(c129_9.x,  sx, c129_13.x), cy0 = mad(c129_9.y,  sy, c129_13.y), cz0 = mad(c129_9.z,  sz, c129_13.z);
                                    uint cm = select(v1762 > cascade_metric(cx0, cy0, cz0, r_check_cascade_z), r_cascade0_on, 8u);
                                    float cx1 = mad(c129_10.x, sx, c129_14.x), cy1 = mad(c129_10.y, sy, c129_14.y), cz1 = mad(c129_10.z, sz, c129_14.z);
                                    cm = select(v1762 > cascade_metric(cx1, cy1, cz1, r_check_cascade_z), 2u | cm, cm);
                                    float cx2 = mad(c129_11.x, sx, c129_15.x), cy2 = mad(c129_11.y, sy, c129_15.y), cz2 = mad(c129_11.z, sz, c129_15.z);
                                    uint ci = firstbitlow(select(v1762 > cascade_metric(cx2, cy2, cz2, r_check_cascade_z), 4u | cm, cm));
                                    bool b1 = (1u == ci), b2 = (2u == ci), b3 = (3u == ci);
                                    acc += t1_h.SampleCmpLevelZero(s7, float2(
                                        0.5f + select(b3, mad(c129_12.x, sx, c129_16.x), select(b2, cx2, select(b1, cx1, cx0))),
                                        0.25f * ((0.5f + (float)asint(ci)) + select(b3, mad(c129_12.y, sy, c129_16.y), select(b2, cy2, select(b1, cy1, cy0))))),
                                        select(b3, mad(c129_12.z, sz, c129_16.z), select(b2, cz2, select(b1, cz1, cz0))));
                                    step_i += 1.0f;
                                    if (step_i >= v2283) break;
                                    g_cnt += 1u;
                                    if (g_cnt >= 4096u) return;
                                }
                            }
                            acc += t1_h.SampleCmpLevelZero(s7, float2(v2255, v2256), v2254);
                            float avg_sh = acc * v1965;
                            sh_r = avg_sh * v2280; sh_g = avg_sh * v2281; sh_b = avg_sh * v2282;
                            sh2_r = sh_r; sh2_g = sh_g; sh2_b = sh_b;
                        }
                        else
                        {
                            sh_r = lf_shadow_scale; sh_g = lf_shadow_scale; sh_b = lf_shadow_scale;
                            sh2_r = lf_shadow_scale; sh2_g = lf_shadow_scale; sh2_b = lf_shadow_scale;
                        }
                    }
                    else
                    {
                        bool v2528 = (1.0f < v1945) || (0.0f > v1945);
                        if ((abs(select(v2528, v1824f, select(v1934, v1930f, select(v1933, v1899f, select(v1932, v1868f, v1824f))))) <= 0.5f) && !v2528)
                        {
                            float4 v2542 = get_t2d(S_T16).SampleLevel(s6, float2(v1948, v1949), 0.0f);
                            if (v1945 <= v2542.y)
                            {
                                float4 v2548 = get_t2d(S_T5).SampleLevel(s6, float2(v1948, v1949), 0.0f);
                                float tr = 1.0f, tg = 1.0f, tb = 1.0f;
                                if (v2548.x < v1945)
                                {
                                    float4 v2553 = get_t2d(S_T3).SampleLevel(s0, float2(v1948, v1949), 0.0f);
                                    tr = v2553.x; tg = v2553.y; tb = v2553.z;
                                }
                                if (v1945 >= v2542.x)
                                {
                                    float cmp_v = t1_h.SampleCmpLevelZero(s7, float2(v1948, v1949), v1945);
                                    tr = lmul(cmp_v, tr); tg = lmul(cmp_v, tg); tb = lmul(cmp_v, tb);
                                }
                                sh_r = tr; sh_g = tg; sh_b = tb;
                                sh2_r = tr; sh2_g = tg; sh2_b = tb;
                            }
                            else
                            {
                                sh_r = 0.0f; sh_g = 0.0f; sh_b = 0.0f;
                                sh2_r = 0.0f; sh2_g = 0.0f; sh2_b = 0.0f;
                            }
                        }
                        else
                        {
                            sh_r = lf_shadow_scale; sh_g = lf_shadow_scale; sh_b = lf_shadow_scale;
                            sh2_r = lf_shadow_scale; sh2_g = lf_shadow_scale; sh2_b = lf_shadow_scale;
                        }
                    }
                }
                else
                {
                    sh_r = 1.0f; sh_g = 1.0f; sh_b = 1.0f;
                    sh2_r = lf_shadow_scale; sh2_g = lf_shadow_scale; sh2_b = lf_shadow_scale;
                }
            }

            // Ambient / sky lighting & probe sampling.
            bool v2602 = (v664 == 0.0f);
            float v2612 = mk_f(K_RS130_Z);
            float v2621 = mad(mk_f(K_RS129_1996_Z), v1653, mk_f(K_RS129_1996_X));
            float v2622 = mad(mk_f(K_RS129_1996_Z), v1654, mk_f(K_RS129_1996_Y));
            float4 v2623 = get_t2da(S_T9).SampleLevel(s0, float3(v2621, v2622, 0.0f), 0.0f);
            float4 v2627 = get_t2da(S_T11).SampleLevel(s0, float3(v2621, v2622, 0.0f), 0.0f);
            float4 v2639 = get_t1d(S_T21).SampleLevel(s0, sqrt(sqrt(max(0.0f, 0.000125f * v664))), 0.0f);
            float v2655 = saturate(cb_row(cb128, cb128_base, 134u).w * v664);
            float v2666 = mad(v2612 * (0.88622755f * (v2623.y - v2627.y)), v2655, v2612 * (0.88622755f * v2627.y));
            float v2671 = mad(v2612 * (0.88622755f * (v2623.x - v2627.x)), v2655, v2612 * (0.88622755f * v2627.x));
            float v2676 = mad(v2612 * (0.88622755f * (v2623.z - v2627.z)), v2655, v2612 * (0.88622755f * v2627.z));
            float4 cb128_69 = cb_row(cb128, cb128_base, 69u);
            float v2683 = cb128_69.x * v2639.x;
            float v2686 = cb128_69.y * v2639.y;
            float v2687 = cb128_69.z * v2639.z;
#if GATHER_HAS_LOCAL_VOLUMES
            v2683 = lmul(lmul(cb128_69.x, mad(mk_f(K_RS133_328_X) - 1.0f, lf_tint_blend, 1.0f)), v2639.x);
            v2686 = lmul(lmul(cb128_69.y, mad(mk_f(K_RS133_328_Y) - 1.0f, lf_tint_blend, 1.0f)), v2639.y);
            v2687 = lmul(lmul(cb128_69.z, mad(mk_f(K_RS133_328_Z) - 1.0f, lf_tint_blend, 1.0f)), v2639.z);
#endif
            float v2688 = mad(cb128_160.w, sh2_b - v1732, v1732);
            float v2689 = mad(cb128_160.w, sh2_g - v1732, v1732);
            float v2691 = mad(cb128_160.w, sh2_r - v1732, v1732);
            float rs131_144w = mk_f(K_RS131_144_W);
            float v2692 = rs131_144w * v2686;
            float v2693 = rs131_144w * v2683;
            float v2698 = rs131_144w * v2687;
            float v2696 = lmul(mk_f(K_RS129_1024_X), log2(mad(mk_f(K_RS129_1024_Y), v660, 1.0f)));
            float v2697_raw_r = lmul(v2671, lf_shadow_scale);
            float v2697_raw_g = lmul(v2666, lf_shadow_scale);
            float v2697_raw_b = lmul(v2676, lf_shadow_scale);
            float v2697 = sqrt(mad(v2697_raw_b, v2697_raw_b, mad(v2697_raw_r, v2697_raw_r, v2697_raw_g * v2697_raw_g)));
            float v2741 = v2697_raw_g, v2742 = v2697_raw_b, v2743 = v2697_raw_r;
            if (1.0f > v2696)
            {
                float v2704 = mk_f(K_RS130_X);
                float v2716 = saturate(19.999996f * (-0.95f + v2696));
                float4 v2717 = get_t3d(S_T17).SampleLevel(s0, float3(v130, v127, max(0.0f, v2696 - mk_f(K_INV_RS129_1012))), 0.0f);
                float v2724 = max(0.0f, 0.88622755f * v2717.z);
                float v2725 = max(0.0f, 0.88622755f * v2717.y);
                float v2726 = max(0.0f, 0.88622755f * v2717.x);
                float v2727 = -v2704;
                v2741 = lmul(mad(mad(v2727, v2725, v2666), v2716, v2704 * v2725), lf_shadow_scale);
                v2742 = lmul(mad(mad(v2727, v2724, v2676), v2716, v2704 * v2724), lf_shadow_scale);
                v2743 = lmul(mad(mad(v2727, v2726, v2671), v2716, v2704 * v2726), lf_shadow_scale);
            }

            bool v2744 = (0.0f < v1298);
            float v2747 = cb_row(cb128, cb128_base, 161u).z * v1421;
            float v2748 = v2747 * v2743;
            float v2749 = v2747 * v2741;
            float v2750 = v2747 * v2742;
            float v2770 = 0.0f, v2771 = 0.0f, v2772 = 0.0f;
            if (v2744)
            {
                float4 v2762 = get_t3d(S_T23).SampleLevel(s2, float3(mad(cb128_63x, v663, 0.5f), mad(cb128_63x, v662, 0.5f), v682), 0.0f);
                v2770 = v2612 * v2762.z;
                v2771 = v2612 * v2762.y;
                v2772 = v2612 * v2762.x;
            }
            float4 cb128_148 = cb_row(cb128, cb128_base, 148u);
            float v2783 = saturate(mad(cb128_148.z, max(max(v1652, v1651), v1650), -1.0f) * -2.0f) * v1443;
            float v2787 = mad(-v2783, v2783, 1.0f);
            float v2795 = 0.07957747f * lmul(v2787, hg_inv_pow15(mad(v567, v2783, mad(v2783, v2783, 1.0f))));
            float v2808 = 0.0f, v2809 = 0.0f, v2810 = 0.0f;
            if (0.0f < v1464)
            {
                float4 v2800 = get_t2d(S_T7).SampleLevel(s0, float2(0.3125f * v1468, v613), 0.0f);
                v2808 = v2800.z * v1464;
                v2809 = v2800.y * v1464;
                v2810 = v2800.x * v1464;
            }
            bool v2811 = (0.0f < v1472);
            float v2813 = saturate(1.25f * v682);
            float v2818 = select(v2811, mad(v623 * v1472, v2813, v2810), v2810);
            float v2820 = select(v2811, mad(v624 * v1472, v2813, v2809), v2809);
            float v2822 = select(v2811, mad(v625 * v1472, v2813, v2808), v2808);
            float v2827 = saturate((v1736 - 0.5f) * 2.0f);
            float v2828 = v1421 * v617;
            float v2832 = v2827 * v2818;
            float v2837 = v2827 * v2820;
            float v2838 = v2827 * v2822;
            float rs131_240 = mk_f(K_RS131_240);
            float v2841 = (rs131_240 * ((v2691 * v1736) * v2683)) * (v2832 + v2795);
            float v2842 = (rs131_240 * ((v2689 * v1736) * v2686)) * (v2837 + v2795);
            float v2851 = mk_f(K_RS131_144_X) * ((v2828 * v2691) * v2697);
            float v2852 = mad(0.5f, 1.0f - v1736, v1736);
            float v2853 = mk_f(K_RS131_144_Y) * ((v2828 * v2689) * v2697);
            float v2854 = mk_f(K_RS131_144_Z) * ((v2828 * v2688) * v2697);
            float v2855 = (rs131_240 * ((v2688 * v1736) * v2687)) * (v2838 + v2795);
            float v3289 = saturate(1.1111112f * ((-0.1f + v1729) + v1735));
            float v3462 = saturate(1.3333334f * (-0.25f + v1736));
            float v3473 = (v824 * v2689) * v3462;
            float v3485 = (v823 * v2691) * v3462;
            float v3488 = (v820 * v2688) * v3462;

            // Light march toward sun when cloud density > 0.
            float v3357 = 0.0f, v3358 = 0.0f, v3359 = 0.0f;
            if (v2744)
            {
                uint v2869 = asuint((int)max(4.0f, (8.0f * saturate(mad(-0.0002f, v660, 1.0f))) * sqrt(max(max(v644, v645), v646))));
                float r_inv_lm_n = 1.0f / (float)asint(v2869);
                uint  lm_i = 0u;
                float lm_b = 1.0f, lm_g = 1.0f, lm_r = 1.0f, lm_prev = 0.0f;
                float4 cb128_74  = cb_row(cb128, cb128_base, 74u);
                float4 cb128_59  = cb_row(cb128, cb128_base, 59u);
                float4 cb128_123 = cb_row(cb128, cb128_base, 123u);
                float4 cb128_124 = cb_row(cb128, cb128_base, 124u);
                float4 cb128_149 = cb_row(cb128, cb128_base, 149u);
                Texture3D<float4> t2_h = get_t3d(S_T2);
                Texture3D<float4> t0_h = get_t3d(S_T0);
                [loop] for (;;)
                {
                    float lm_u = (0.5f + (float)asint(lm_i)) * r_inv_lm_n;
                    float lm_d = 500.0f * (lm_u * lm_u);
                    float ly = mad(cb128_74.y, lm_d, v662);
                    float lx = mad(cb128_74.x, lm_d, v663);
                    float ldy = ly - v290.w;
                    float ldx = lx - v290.z;
                    float lz = mad(cb128_74.z, lm_d, v664);
                    float ldz = v308 + lz;
                    float lh = saturate(((sqrt(mad(ldz, ldz, mad(ldx, ldx, ldy * ldy))) - v308) - cb128_62.x) * cb128_62.z);
                    if ((1.0f > lh) && (0.0f < lh))
                    {
                        float4 lc = t2_h.SampleLevel(s2, float3(mad(cb128_63x, lx, 0.5f), mad(cb128_63x, ly, 0.5f), lh), 0.0f);
                        if ((0.0f < lc.w) || (0.0f < lc.z) || (0.0f < lc.x) || (0.0f < lc.y))
                        {
                            float4 ln0 = t0_h.SampleLevel(s4, float3(mad(cb128_150.x, lx, cb128_123.x), mad(cb128_150.x, ly, cb128_123.y), mad(cb128_150.x, lz, cb128_123.z)), 2.0f);
                            float4 ln1 = t0_h.SampleLevel(s4, float3(mad(cb128_150.y, lx, cb128_124.x), mad(cb128_150.y, ly, cb128_124.y), mad(cb128_150.y, lz, cb128_124.z)), 2.0f);
                            float ls = saturate(32.0f * lh);
                            float lcov[4] = { ls * lc.x, ls * lc.y, ls * lc.z, ls * lc.w };
                            float n0x = mad(ln0.x, 2.0f, -1.0f), n0y = mad(ln0.y, 2.0f, -1.0f);
                            float n1y = mad(ln1.y, 2.0f, -1.0f), n1x = mad(ln1.x, 2.0f, -1.0f);
                            float lm_dens = 0.0f;
                            [unroll] for (uint ch = 0u; ch < 4u; ch++)
                            {
                                float cv = lcov[ch];
                                if (0.0f < cv)
                                {
                                    uint r0 = 186u + ch * 7u;
                                    float4 cr0 = cb_row(cb128, cb128_base, r0);
                                    float4 cr1 = cb_row(cb128, cb128_base, r0 + 1u);
                                    float4 cr2 = cb_row(cb128, cb128_base, r0 + 2u);
                                    float4 cr3 = cb_row(cb128, cb128_base, r0 + 3u);
                                    float4 cr4 = cb_row(cb128, cb128_base, r0 + 4u);
                                    float  cr6x = cb_row(cb128, cb128_base, r0 + 6u).x;
                                    float th = saturate(mad(lh, cr2.w, cr2.z));
                                    float ny = mad(mad(cr4.y, n1y, cr3.y * n1x), mad(cr1.y - cr0.y, th, cr0.y), mad(cr4.w - cr3.w, cv, cr3.w));
                                    float d0 = max(0.0f, (mad(cr1.w - cr0.w, th, cr0.w) * saturate(cr2.x * cv)) * mad(mad(cr4.x, n0y, cr3.x * n0x), mad(cr1.x - cr0.x, th, cr0.x), ny));
                                    lm_dens = max(lm_dens, mad(cb128_149.w - cb128_149.z, saturate(mad(abs(mad(-d0, cr6x, cv)), cb128_149.y, cb128_149.x)), cb128_149.z) * (cr6x * d0));
                                }
                            }
                            float sat_d = saturate(lm_dens);
                            if (0.0f < sat_d)
                            {
                                float seg = -1.442695f * (lm_d - lm_prev);
                                lm_r = lmul(exp2(seg * (cb128_59.x * sat_d)), lm_r);
                                lm_g = lmul(exp2(seg * (cb128_59.y * sat_d)), lm_g);
                                lm_b = lmul(exp2(seg * (cb128_59.z * sat_d)), lm_b);
                            }
                        }
                    }
                    if ((0.0f == lm_b) || (0.0f == lm_g) || (0.0f == lm_r)) break;
                    lm_i += 1u;
                    if (asint(lm_i) >= asint(v2869)) break;
                    if (lm_i >= 4096u) return;
                    lm_prev = lm_d;
                }
                float v3272 = -0.01f + lm_r;
                float v3273 = -0.01f + lm_g;
                float v3274 = -0.01f + lm_b;
                float v3277 = saturate(1.010101f * v3272);
                float v3285 = saturate(1.010101f * v3273);
                float v3281 = saturate(1.010101f * v3274);
                float v3291 = max(max(v1293, v1292), v1291);
                float v3314 = abs(cb128_69.w);
                float v3315 = mad(v3314, mad(v3289, sh_r, -1.0f), 1.0f);
                float v3316 = mad(v3314, mad(v3289, sh_g, -1.0f), 1.0f);
                float v3319 = mad(v3314, mad(v3289, sh_b, -1.0f), 1.0f);
                float4 cb128_130 = cb_row(cb128, cb128_base, 130u);
                float4 cb128_131 = cb_row(cb128, cb128_base, 131u);
                float v3337 = saturate(mad(v3291, cb128_130.z, cb128_131.z));
                float v3341 = mad(0.31830987f, saturate(mad(v3291, cb128_130.y, cb128_131.y)), saturate(mad(v3291, cb128_130.x, cb128_131.x)) * v621);
                v3359 = mad(v3337 * v2772, mad(0.75f, mad(-v3315, v3277, 1.0f), v3315 * v3277), mad((v2693 * v3277) * (v3341 + v2832), v3289 * sh_r, mad(0.5f, saturate(mad(v3272, -1.010101f, 1.0f)), v3277) * v2851));
                v3358 = mad(v3337 * v2771, mad(0.75f, mad(-v3316, v3285, 1.0f), v3316 * v3285), mad((v2692 * v3285) * (v3341 + v2837), v3289 * sh_g, mad(0.5f, saturate(mad(v3273, -1.010101f, 1.0f)), v3285) * v2853));
                v3357 = mad(v3337 * v2770, mad(0.75f, mad(-v3319, v3281, 1.0f), v3319 * v3281), mad((v2698 * v3281) * (v3341 + v2838), v3289 * sh_b, mad(0.5f, saturate(mad(v3274, -1.010101f, 1.0f)), v3281) * v2854));
            }

            // Ground emission / bounce map (t15).
            float4 cb128_139 = cb_row(cb128, cb128_base, 139u);
            float4 cb128_140 = cb_row(cb128, cb128_base, 140u);
            float4 cb128_137 = cb_row(cb128, cb128_base, 137u);
            float4 cb128_136 = cb_row(cb128, cb128_base, 136u);
            float4 cb128_180 = cb_row(cb128, cb128_base, 180u);
            float4 cb128_141 = cb_row(cb128, cb128_base, 141u);
            float4 v3393 = get_t2d(S_T15).SampleLevel(s5, float2(mad(cb128_139.z, v663, cb128_139.x), mad(cb128_139.w, v662, cb128_139.y)), max(0.0f, cb128_148.w + (1.0f + log2(select(v2602, 0.0f, v664 * mk_f(K_INV_138Z))))));
            float v3416 = mad(cb128_140.w - cb128_140.z, saturate(mad(v859, cb128_140.x, cb128_140.y)), cb128_140.z);
            float v3420 = exp2(lmul(cb128_137.w, log2(saturate(1.0f - mad(cb128_137.z, v664, cb128_137.y)))));
            float v3433 = lmul(v3420, mad(cb128_136.x, v3393.x, cb128_180.y)) * v3416;
            float v3434 = lmul(v3420, mad(cb128_136.y, v3393.y, cb128_180.z)) * v3416;
            float v3435 = lmul(v3420, mad(cb128_136.z, v3393.z, cb128_180.w)) * v3416;
            float v3455 = 1.0f;
            if (cb128_141.z != -1.0f)
            {
                float v3437 = v662 - cb128_141.y;
                float v3438 = v663 - cb128_141.x;
                float v3445 = mad(cb128_141.z, sqrt(mad(v3438, v3438, v3437 * v3437)), -cb128_141.w);
                float v3449 = saturate(lmul(v3445, mk_f(K_INV_141W)));
                v3455 = mad(v3449 * v3449, mad(-2.0f, v3449, 3.0f), 0.0001f);
            }
            float v3457 = v3434 * v3455;
            float v3458 = v3433 * v3455;
            float v3459 = v3435 * v3455;
            float v2751 = cb128_162.w * v2748;
            float v2752 = cb128_162.w * v2749;
            float v2753 = cb128_162.w * v2750;
            float v2856 = v2851 * v2852;
            float v2857 = v2853 * v2852;
            float v2858 = v2854 * v2852;
            float lf_emit_scale = shadow_off ? lf_shadow_scale : 1.0f;
            float v3515 = v659 + v632;
            float rs128_1224 = mk_f(K_RS128_1224);
            float v3522 = mad(med3_f32(v3485, 0.0f, rs128_1224) * v1421, 1.0f, mad(mad(mad(lf_emit_scale, v3458, v2841), v1421, v2748 + v2856), v1652, mad(mad(v3458 * v1421, lf_emit_scale, v2751), v814, v3359 * v1293)));
            float v3523 = mad(med3_f32(v3473, 0.0f, rs128_1224) * v1421, 1.0f, mad(mad(mad(lf_emit_scale, v3457, v2842), v1421, v2749 + v2857), v1651, mad(mad(v3457 * v1421, lf_emit_scale, v2752), v815, v3358 * v1292)));
            float v3524 = mad(med3_f32(v3488, 0.0f, rs128_1224) * v1421, 1.0f, mad(mad(mad(lf_emit_scale, v3459, v2855), v1421, v2750 + v2858), v1650, mad(mad(v3459 * v1421, lf_emit_scale, v2753), v816, v3357 * v1291)));
            float v3526 = max(max((v1293 + v814) + v1652, (v1292 + v815) + v1651), (v1291 + v816) + v1650);
            float r_s22 = v3522 * (1.0f / max(0.000001f, v1648));
            float r_s23 = v3523 * (1.0f / max(0.000001f, v1647));
            float r_s24 = v3524 * (1.0f / max(0.000001f, v1649));

            uint  v3567 = v641;
            float v3568 = v642, v3569 = v643, v3570 = v648;
            float v3571 = v650, v3572 = v651, v3573 = v652;
            if ((v462 < v3515) && (v632 < v462))
            {
                float v3535 = -1.442695f * (v462 - v632);
                float v3541 = exp2(v3535 * v1648);
                float v3542 = exp2(v3535 * v1647);
                float v3543 = exp2(v3535 * v1649);
                v3567 = 1u;
                v3568 = mad((1.0f - v3543) * r_s24, v646, v631);
                v3569 = mad((1.0f - v3542) * r_s23, v645, v630);
                v3570 = mad((1.0f - v3541) * r_s22, v644, v629);
                v3571 = lmul(v3543, v646);
                v3572 = lmul(v3541, v644);
                v3573 = lmul(v3542, v645);
            }
            float v3574 = -1.442695f * v659;
            float v3589 = exp2(v3574 * v1648);
            float v3590 = exp2(v3574 * v1647);
            float v3591 = exp2(v3574 * v1649);
            float v3602 = (1.0f - v3589) * r_s22;
            float v3605 = mad(v3602, v644, v629);
            float v3608 = lmul(v3589, v644);
            float v3609 = (1.0f - v3591) * r_s24;
            float v3610 = (1.0f - v3590) * r_s23;
            float v3611 = mad(v3609, v646, v631);
            float v3614 = mad(v3610, v645, v630);
            float v3615 = v3608 * v3608;
            float v3618 = lmul(v3591, v646);
            float v3619 = max(1.0e-12f, max(max(v3602, v3610), v3609));
            bool  v3621 = (v3515 == 0.0f);
            float v3623 = saturate(select(v3621, 0.0f, v3515 * mk_f(K_INV_65W)));
            float v3627 = lmul(v3590, v645);
            float v3628 = mad(v3619, v632, v635);
            float v3629 = v3619 + v634;
            float r_wind_next = r_wind_w + select(v1288_pos, v3619, 0.0f);
            float v3636 = mad(v3615 * v3615, v632 - v640, v640);

            uint  v3720 = v653;
            float v3721 = v659;
            if (1.0f > v3623)
            {
                float4 cb128_155 = cb_row(cb128, cb128_base, 155u);
                float4 cb128_154 = cb_row(cb128, cb128_base, 154u);
                float4 cb128_153 = cb_row(cb128, cb128_base, 153u);
                float v3657 = (float)asuint(cb128_155.y);
                float v3658 = (float)asuint(cb128_155.x);
                float v3659 = (float)asuint(cb128_155.z);
                float v3670 = lmul(cb128_154.w, log2(mad(cb128_154.z, v3515, 1.0f)));
                float4 v3675 = get_t3d(S_T10).SampleLevel(s0, float3(v130, v127, v3670), 0.0f);
                float v3681 = asfloat(v653);
                uint  v3688 = asuint((int)min(-1.0f + v3659, floor(v3659 * v3670)));
                float4 v3690 = get_t3d(S_T13).Load(int4(asuint((int)min(-1.0f + v3658, floor(v3658 * v130))), asuint((int)min(-1.0f + v3657, floor(v3657 * v127))), v3688, 0));
                float v3709 = saturate(mad(-saturate(1.0f - v3681), v3623, v3675.x));
                float v3716 = mad(cb128_153.z - 1.0f, v3709, 1.0f) * mad(saturate(cb128_154.y * (-1.0f + exp2(cb128_154.x * v3515))), mad(mad(v3623, cb128_153.y - 1.0f, 1.0f), cb128_153.x, -0.1f), 0.1f);
                float v3717 = mad(0.1f, 1.0f - max(max(v3608, v3627), v3618), 1.0f) * (v3690.x - max(0.0f, mad(-1.0f + exp2(cb128_155.w * (cb_row(cb128, cb128_base, 156u).z * (float)asint(v3688))), -cb_row(cb128, cb128_base, 157u).x, v3515)));
                v3720 = asuint(max(0.0f, v3681 - v3709));
                v3721 = min(v3716, v3717);
            }
            float v3722 = max(0.1f, v3721);

            if (v153)
            {
                float r_froxel_scale = 68.0f * v290.x;
                float r_inv_ff = mk_f(K_INV_FROXEL_FAR);
                bool  v3743 = (r_froxel_scale == 0.0f);
                uint  v3747 = asuint((int)select(v3743, 0.0f, r_froxel_scale * log2(mad(saturate(lmul(v647, r_inv_ff)), v290.y, 1.0f))));
                uint  v3748 = asuint((int)select(v3743, 0.0f, r_froxel_scale * log2(mad(saturate(select(v3621, 0.0f, v3515 * r_inv_ff)), v290.y, 1.0f))));
                if (asint(v3747) < asint(v3748))
                {
                    RWTexture3D<float4> u0 = open_u3d(11u);
                    RWTexture3D<float4> u1 = open_u3d(12u);
                    float4 f_u1 = float4(finite_rgb(float3(v3605, v3614, v3611)), 0.0f);
                    float4 f_u0 = float4(finite_rgb(float3(v3608, v3627, v3618)), 1.0f);
                    uint fg = 0u, fz = v3747;
                    [loop] for (;;)
                    {
                        u1[uint3(v83, v84, fz)] = f_u1;
                        u0[uint3(v83, v84, fz)] = f_u0;
                        fz += 1u;
                        if (fz == v3748) break;
                        fg += 1u;
                        if (fg >= 4096u) return;
                    }
                }
            }

            uint  v3782 = v627 + 1u;
            float v3773 = select(v3515 > v444.x, v633, max(v633, v3526));
            bool  v3778 = (v1416 != 0.0f) || (v3515 > v423) || ((cb128_65.z >= v3618) && (cb128_65.z >= v3627) && (cb128_65.z >= v3608));
            if (!v3778)
            {
                if (v3782 >= 4096u) return;
                v627 = v3782; v629 = v3605; v630 = v3614; v631 = v3611; v632 = v3515;
                v633 = v3773; v634 = v3629; v635 = v3628; r_wind_w = r_wind_next;
                v640 = v3636; v641 = v3567; v642 = v3568; v643 = v3569;
                v644 = v3608; v645 = v3627; v646 = v3618; v647 = v3515;
                v648 = v3570; v649 = v1416; v650 = v3571; v651 = v3572; v652 = v3573;
                v653 = v3720; v654 = v3722;
                continue;
            }
            v3786 = v3605; v3787 = v3614; v3788 = v3611; v3789 = v3773; v3790 = v3629; v3791 = v3628;
            r_wind_out = r_wind_next; v3796 = v3636; v3797 = v3567; v3798 = v3568; v3799 = v3569;
            v3800 = v3608; v3801 = v3627; v3802 = v3618; v3803 = v3570; v3804 = v1416;
            v3805 = v3571; v3806 = v3572; v3807 = v3573; v3808 = v3515; v3809 = (float)v3782;
            break;
        }
    }

    if (v153)
    {
        float r_froxel_scale = 68.0f * v290.x;
        float r_inv_ff = mk_f(K_INV_FROXEL_FAR);
        bool  v3826 = (r_froxel_scale == 0.0f);
        uint  v3828 = asuint((int)select(v3826, 0.0f, r_froxel_scale * log2(mad(saturate(lmul(v3808, r_inv_ff)), v290.y, 1.0f))));
        if (asint(68u) > asint(v3828))
        {
            RWTexture3D<float4> u0 = open_u3d(11u);
            RWTexture3D<float4> u1 = open_u3d(12u);
            uint  v3840 = asuint((int)select(v3826, 0.0f, r_froxel_scale * log2(mad(saturate(lmul(v423, r_inv_ff)), v290.y, 1.0f))));
            float4 f_u1 = float4(finite_rgb(float3(v3786, v3787, v3788)), 0.0f);
            float3 f_u0_rgb = finite_rgb(float3(v3800, v3801, v3802));
            uint fg = 0u, fz = v3828;
            [loop] for (;;)
            {
                u1[uint3(v83, v84, fz)] = f_u1;
                u0[uint3(v83, v84, fz)] = float4(f_u0_rgb, select(asint(fz) > asint(v3840), 0.0f, 1.0f));
                fz += 1u;
                if (68u == fz) break;
                fg += 1u;
                if (fg >= 4096u) return;
            }
        }
    }

    // Resolve & lazy UAV stores (u2..u9).
    float v3855 = v3801 - cb128_65.z;
    float v3856 = v3802 - cb128_65.z;
    float v3857 = v3807 - cb128_65.z;
    float v3858 = v3805 - cb128_65.z;
    float v3859 = 1.0f / (1.0f - cb128_65.z);
    uint  v3860 = asuint(v3859);
    float v3869 = v3800 - cb128_65.z;
    float v3870 = v3806 - cb128_65.z;
    float v3872 = asfloat(select(isinf(v3859), v3860 & 0x7fffffffu, v3860));
    float v3876 = saturate(lmul(v3872, v3855));
    float v3880 = saturate(lmul(v3872, v3869));
    float v3884 = saturate(lmul(v3872, v3856));
    float v3888 = saturate(lmul(v3872, v3870));
    float v3892 = saturate(lmul(v3872, v3857));
    float v3896 = saturate(lmul(v3872, v3858));

    float4 cb128_161 = cb_row(cb128, cb128_base, 161u);
    float v3947 = v3884, v3948 = v3786, v3949 = v3787, v3950 = v3788;
    float v3951 = v3790, v3952 = v3791, v3953 = v3796, v3954 = v3880, v3955 = v3876;
    if ((mk_f(K_RS132_56) < v3808) && (0.0f < v3804))
    {
        float2 v3906 = raw_load_f2(B_RS128, 1772u);
        float2 v3910 = raw_load_f2(B_RS128, 1760u);
        float4 v3917 = get_t2d(S_T24).SampleLevel(s0, float2(mad(v3910.x, mad(v3808, v154, v303), v3906.x), mad(v3910.y, mad(v3808, v155, v312), v3906.y)), 0.0f);
        float v3931 = max(0.05f, saturate(mad(v3808, cb128_161.x, cb128_161.y)));
        float rs130_z = mk_f(K_RS130_Z);
        float v3932 = rs130_z * v3917.y;
        float v3933 = rs130_z * v3917.z;
        float v3934 = rs130_z * v3917.x;
        float v3939 = max(max(v3934, v3932), v3933);
        v3947 = 0.0f;
        v3948 = mad(v3934 * v3880, v3931, v3786);
        v3949 = mad(v3932 * v3876, v3931, v3787);
        v3950 = mad(v3933 * v3884, v3931, v3788);
        v3951 = v3939 + v3790;
        v3952 = mad(v3939, v3808, v3791);
        v3953 = v3808;
        v3954 = 0.0f;
        v3955 = 0.0f;
    }

    float v3958 = cb128_145.w;
    bool  v3960 = (0u != v3797) || (0u == v463);
    float v3961 = select(v3960, v3888, v3954);
    float v3962 = select(v3960, v3803, v3948);
    float v3963 = select(v3960, v3892, v3955);
    float v3964 = select(v3960, v3896, v3947);
    float v3966 = select(v3960, v3799, v3949);
    float v3967 = select(v3960, v3798, v3950);
    float v3969 = select(v3953 > v278, min(v3953, v73.y), v73.y);
    float v3983 = v3947, v3984 = v3954, v3985 = v3955;
    if ((v3958 + v3958) > v73.y)
    {
        float v3978 = max(0.05f, saturate(mad(v73.y, cb128_161.x, cb128_161.y)));
        v3983 = v3978 * v3947;
        v3984 = v3978 * v3954;
        v3985 = v3978 * v3955;
    }
    bool  v3987 = (0.0f < v3951);
    float r_wind_scale = ((0.0f < v3790) && (r_wind_out != 0.0f)) ? (r_wind_out * (1.0f / v3790)) : 0.0f;
    float v3997 = finite_f(select(v3987, lmul(v3952, 1.0f / v3951), v3952));
    float v4007 = select(v3987 || (0.0f > v3951), v3997, v3969);
    float v4033 = mk_f(K_RS130_Y);
    float4 cb128_122 = cb_row(cb128, cb128_base, 122u);
    float v4043 = mad(v4007, v154, -cb128_122.x * r_wind_scale);
    float v4044 = mad(v4007, v155, -cb128_122.y * r_wind_scale);
    float v4045 = mad(v4007, v156, -cb128_122.z * r_wind_scale);
    float v4052 = max(0.05f, saturate(mad(v462, cb128_161.x, cb128_161.y)));
    float v4056 = finite_f(v4033 * v3948);
    float4 c131_26 = cb_row(cb131, cb131_base, 26u);
    float4 c131_27 = cb_row(cb131, cb131_base, 27u);
    float4 c131_28 = cb_row(cb131, cb131_base, 28u);
    float4 c131_29 = cb_row(cb131, cb131_base, 29u);
    float v4064 = c131_29.x + mad(c131_28.x, v4045, mad(c131_27.x, v4044, c131_26.x * v4043));
    float v4065 = c131_29.y + mad(c131_28.y, v4045, mad(c131_27.y, v4044, c131_26.y * v4043));
    float v4066 = finite_f(v4033 * v3950);
    float v4067 = finite_f(v4033 * v3949);
    float v4068d = c131_29.w + mad(c131_28.w, v4045, mad(c131_27.w, v4044, c131_26.w * v4043));
    float v4068 = (v4068d != 0.0f) ? (1.0f / v4068d) : 0.0f;
    float3 u5_rgb = finite_rgb(float3(v3984, v3985, v3983));

    open_u2d(16u)[uint2(v69, v68)] = float4(v4056, v4067, v4066, 0.0f);
    open_u2d(14u)[uint2(v69, v68)] = float4(finite_rgb(float3(v4033 * v3962, v4033 * v3966, v4033 * v3967)), 0.0f);
    open_u2d(10u)[uint2(v69, v68)] = float4(u5_rgb, 0.0f);
    open_u2d( 9u)[uint2(v69, v68)] = float4(finite_rgb(float3(v4052 * v3961, v4052 * v3963, v4052 * v3964)), 0.0f);
    open_u2d(15u)[uint2(v69, v68)] = float4(
        finite_rgb(float3(
            mad( 0.5f, lmul(v4064, v4068), 0.5f - v130),
            mad(-0.5f, lmul(v4065, v4068), 0.5f - v127),
            v3997)),
        finite_f(v3951 * (1.0f / max(1.0f, v3809))));

    RWTexture2D<float4> u3 = open_u2d(18u);
    float4 v4094 = u3[uint2(v69, v68)];
    u3[uint2(v69, v68)] = float4(max(0.000001f, finite_f(v3789)), v4094.y, v4094.z, v4094.w);

    RWTexture2D<float4> u2 = open_u2d(13u);
    float4 v4098 = u2[uint2(v69, v68)];
    u2[uint2(v69, v68)] = float4(
        finite_f(mad(v4098.x, max(max(u5_rgb.x, u5_rgb.y), u5_rgb.z), mad(0.0721f, v4066, mad(0.2125f, v4056, 0.7154f * v4067)))),
        v4098.y, v4098.z, v4098.w);

    open_u2d(17u)[uint2(v69, v68)] = float4(0.0f, 0.0f, 0.0f, 0.0f);
}
