// 19acd330dacc8f32, pixel: RAGE9 Uber Deferred G-Buffer (6-RT PBR + Multi-Layer Material Extensions).
// Portable Wave=NONE HLSL 6.6 replacement (Xe2-HPG / Alchemist / NVIDIA / AMD parity).
//
// Binding contract (Step-0 verified against translated DXIL, shader_replace.rs refused=0):
// - b0, space0: UserData (16 dwords, uint4 ud[4]):
//     ud[2+z].x = Table A (dw8), ud[2+z].y = Table B (dw9), ud[2+z].z = Table C (dw10),
//     ud[3+z].z = matOff (dw14).
//     Dynamic helper-safe guard `ud_zero = asuint(inp.svPos.x) >> 31u` keeps `ud[2+z]`/`ud[3+z]`
//     dynamic under DXC `-O3` for NVIDIA mesh-shader pipeline #2811 safety without `svPos.w < 0` OOB.
// - NO b128/b129 DirectConstant, NO ud[4]:
//     cb128 (344 B) -> Table C entry 0 (`tabC_w + 0u`), CBV base `(w >> 31) ? (w << 4) : 0u`.
//     cb129 (4 B)   -> Table B entry 10 (`tabB_w + 40u`), CBV base `(w >> 31) ? (w << 4) : 0u`.
// - t252, space1: descriptor table slot lists; t253, space1: per-slot raw view shifts.
// - SamplerDescriptorHeap[64, 67, 71, 75] (0 static samplers).
// - ISG1: 16 elements / 13 regs (float3/float4 + nointerpolation uint col3/tc20/isFrontFace;
//         matches MS 0a2ea81c/29f7805f; unused TEXCOORD22 omitted).
// - OSG1: 6 RTs (SV_Target0..3 float4, SV_Target4 float2, SV_Target5 float4).
// - NO [WaveSize(...)], NO [earlydepthstencil], NO float16_t/half.

#include "view_heap_layout.hlsli"

cbuffer UserData : register(b0, space0) { uint4 ud[4]; };

ByteAddressBuffer t_tables : register(t252, space1);
ByteAddressBuffer t_shifts : register(t253, space1);

static const uint SHIFT_MAX_SLOT = 2097151u;
static const uint RAW_MAX_OFFSET = 2147483584u;

uint table_word_w(uint tab_word_off, uint byte_off)
{
    return t_tables.Load(min(tab_word_off + byte_off, RAW_MAX_OFFSET));
}

uint raw_shift_base(uint w)
{
    return ((w >> 31u) != 0u) ? (w << 4u) : t_shifts.Load(min(w, SHIFT_MAX_SLOT) << 2u);
}

uint cbv_base(uint w)
{
    return ((w >> 31u) != 0u) ? (w << 4u) : 0u;
}

ByteAddressBuffer open_table_bab(uint w)
{
    uint slot = min(((w >> 31u) != 0u) ? HEAP_VIEW_SLOT : w, NULL_SLOT);
    ByteAddressBuffer b = ResourceDescriptorHeap[slot];
    return b;
}

uint raw_off(uint base_off, uint off)
{
    uint sum = base_off + off;
    return min((sum < base_off) ? off : sum, RAW_MAX_OFFSET);
}

uint cbv_load(ByteAddressBuffer buf, uint base_off, uint byte_off)
{
    return buf.Load(min(base_off + byte_off, RAW_MAX_OFFSET));
}

Texture2D<float4> open_tex2d(uint idx)
{
    Texture2D<float4> t = ResourceDescriptorHeap[min(idx & 0x07ffffffu, TITLE_LIMIT)];
    return t;
}

Texture2D<float4> open_tex2d_nu(uint idx)
{
    Texture2D<float4> t = ResourceDescriptorHeap[NonUniformResourceIndex(min(idx & 0x07ffffffu, TITLE_LIMIT))];
    return t;
}

Texture2DArray<float4> open_tex2darr(uint idx)
{
    Texture2DArray<float4> t = ResourceDescriptorHeap[min(idx & 0x07ffffffu, TITLE_LIMIT)];
    return t;
}

float lmul(float a, float b)
{
    return ((a == 0.0f) || (b == 0.0f)) ? 0.0f : (a * b);
}

float rdn_frac(float x)
{
    float r = frac(x);
    return (r >= 1.0f) ? asfloat(0x3f7fffffu) : r;
}

uint ubfe_u32(uint width, uint offset, uint val)
{
    return (width >= 32u) ? (val >> offset) : ((val >> offset) & ((1u << width) - 1u));
}

struct PSInput
{
    noperspective float4 svPos       : SV_Position;     // reg 0:  xyzw
    linear float4        col0        : COLOR0;          // reg 1:  xyzw
    linear float4        col1        : COLOR1;          // reg 2:  xyzw
    nointerpolation uint col3        : COLOR3;          // reg 3:  x
    nointerpolation uint tc20        : TEXCOORD20;      // reg 3:  y
    nointerpolation uint isFrontFace : SV_IsFrontFace;  // reg 3:  z
    linear float4        tc0         : TEXCOORD0;       // reg 4:  xyzw
    linear float2        tc1         : TEXCOORD1;       // reg 5:  xy
    linear float2        tc2         : TEXCOORD2;       // reg 5:  zw
    linear float3        tc3         : TEXCOORD3;       // reg 6:  xyz
    linear float3        tc4         : TEXCOORD4;       // reg 7:  xyz
    linear float3        tc13        : TEXCOORD13;      // reg 8:  xyz
    linear float4        tc5         : TEXCOORD5;       // reg 9:  xyzw
    linear float4        tc6         : TEXCOORD6;       // reg 10: xyzw
    linear float3        tc10        : TEXCOORD10;      // reg 11: xyz
    linear float4        tc19        : TEXCOORD19;      // reg 12: xyzw
};

struct PSOutput
{
    float4 rt0 : SV_Target0;
    float4 rt1 : SV_Target1;
    float4 rt2 : SV_Target2;
    float4 rt3 : SV_Target3;
    float2 rt4 : SV_Target4;
    float4 rt5 : SV_Target5;
};

float2 pick_decal_uv(uint mode_word, PSInput inp)
{
    uint m = mode_word & 255u;
    float2 uv_hi = (m > 3u) ? inp.tc2 : inp.tc1;
    float2 uv_lo = (m == 1u) ? inp.tc0.xy : inp.tc0.zw;
    return (m > 2u) ? uv_hi : uv_lo;
}

float2 xform_decal_uv(float2 uv, uint3 m)
{
    float m01 = f16tof32(m.y >> 16u);
    float tx  = f16tof32(m.x);
    float m11 = f16tof32(m.z >> 16u);
    float ty  = f16tof32(m.x >> 16u);
    float u = mad(uv.x, f16tof32(m.y), mad(uv.y, m01, tx));
    float v = mad(uv.x, f16tof32(m.z), mad(uv.y, m11, ty));
    return float2(u, v);
}

float2 decode_decal_uv(uint4 hdr, PSInput inp)
{
    return xform_decal_uv(pick_decal_uv(hdr.x, inp), hdr.yzw);
}

float glint_rcp_refine(float d, float r)
{
    uint dm = (asuint(d) & 0x007fffffu) | 0x00800000u;
    uint de = (asuint(d) >> 23u) & 255u;
    bool ok = (de - 1u) <= 250u;
    uint rm = (asuint(r) & 0x007fffffu) | 0x00800000u;
    uint prod = dm * rm;
    float scale = (asfloat(asuint(r) & 0x7fffffffu) * asfloat(asuint(d) & 0x7f800000u)) * asfloat(0x34000000u);
    uint r1 = asuint(r) - (uint)(int)round((float)(int)prod * scale);
    uint r1m = (r1 & 0x007fffffu) | 0x00800000u;
    uint p2 = (dm * r1m) << 1u;
    uint neg_dm = 0u - dm;
    uint r2 = r1 - (((int)p2 > (int)dm) ? 1u : 0u) + (((int)p2 < (int)neg_dm) ? 1u : 0u);
    return ok ? asfloat(r2) : r;
}

float glint_cell_dist2(uint hx, uint hy, uint hy_mul, float dx_base, float dy_base)
{
    uint a  = hy_mul + hx;
    uint b  = 0x00c083c5u * (a & 0x00ffffffu) + hy;
    uint a1 = (a >> 12u) ^ a;
    uint b1 = (b >> 12u) ^ b;
    uint a2 = 0x00c083c5u * (b1 & 0x00ffffffu) + a1;
    uint a2m = a2 & 0x00ffffffu;
    uint b2 = 0x00c083c5u * a2m + b1;
    uint rx = a2m ^ (a2 >> 12u);
    uint ry = (b2 & 0x00ffffffu) ^ (b2 >> 12u);
    float ox = mad(asfloat(0x33800000u), (float)rx, dx_base);
    float oy = mad(asfloat(0x33800000u), (float)ry, dy_base);
    return mad(ox, ox, oy * oy);
}

// 3x3 Voronoi cell search + 3D cell hash returning (w0, w1, w2) masked to 24 bits.
uint3 glint_voronoi_hash(float sx, float sy)
{
    float fx = floor(sx);
    float fy = floor(sy);
    float rx = rdn_frac(sx);
    float ry = rdn_frac(sy);
    uint cx[3] = { (uint)(fx - 1.0f), (uint)fx, (uint)(fx + 1.0f) };
    uint cy[3] = { (uint)(fy - 1.0f), (uint)fy, (uint)(fy + 1.0f) };
    float dx_b[3] = { -1.0f - rx, -rx, 1.0f - rx };
    float dy_b[3] = { -1.0f - ry, -ry, 1.0f - ry };
    uint hx[3];
    [unroll] for (uint i = 0u; i < 3u; ++i) {
        hx[i] = 0x00c083c5u * (cx[i] & 0x00ffffffu) + 0x3c6ef35fu;
    }
    float best_d2 = 1.0f;
    uint best_x = 0u;
    uint best_y = 0u;
    [unroll] for (uint j = 0u; j < 3u; ++j) {
        uint hy = 0x00c083c5u * (cy[j] & 0x00ffffffu) + 0x3c6ef35fu;
        uint hy_mul = 0x00c083c5u * (hy & 0x00ffffffu);
        [unroll] for (uint i = 0u; i < 3u; ++i) {
            float d2 = glint_cell_dist2(hx[i], hy, hy_mul, dx_b[i], dy_b[j]);
            if (d2 <= best_d2) {
                best_d2 = d2;
                best_x = cx[i];
                best_y = cy[j];
            }
        }
    }
    uint hz = 0x3c6ef35fu + (0x00c083c5u * 0x000f422fu);
    uint bx = 0x00c083c5u * (best_x & 0x00ffffffu) + 0x3c6ef35fu;
    uint by = 0x00c083c5u * (best_y & 0x00ffffffu) + 0x3c6ef35fu;
    uint bym = by & 0x00ffffffu;
    uint hzm = hz & 0x00ffffffu;
    uint t0 = bym * hzm + bx;
    uint t0m = t0 & 0x00ffffffu;
    uint t1 = t0m * hzm + by;
    uint t1m = t1 & 0x00ffffffu;
    uint t2 = t0m * t1m + hz;
    uint u0 = (t0 >> 12u) ^ t0;
    uint u1 = (t1 >> 12u) ^ t1;
    uint u2 = (t2 >> 12u) ^ t2;
    uint u1m = u1 & 0x00ffffffu;
    uint u2m = u2 & 0x00ffffffu;
    uint w0 = (u1m * u2m + u0) & 0x00ffffffu;
    uint w1 = (w0 * u2m + u1) & 0x00ffffffu;
    uint w2 = (w0 * w1 + u2) & 0x00ffffffu;
    return uint3(w0, w1, w2);
}

// Returns float4(nx, ny, nz, hit_mask) for one glint Voronoi LOD.
float4 glint_eval_sparkle(uint3 h, float density, float rough2, ByteAddressBuffer gl_buf, uint gl_off)
{
    if (asfloat(0x33800000u) * (float)h.x >= density) {
        return float4(0.0f, 0.0f, 1.0f, 0.0f);
    }
    uint2 gl_r = gl_buf.Load2(gl_off);
    float g0 = asfloat(gl_r.x);
    float g1 = asfloat(gl_r.y);
    float r4 = rough2 * rough2;
    float s = sqrt(mad(rough2, rough2, -min(asfloat(0x3b752968u), r4 * 0.5f)));
    float p = asfloat(0x33800000u) * (float)h.y;
    float q = asfloat(0x33800000u) * (float)h.z;
    float w = mad(g0, saturate(g1 * rough2), 1.0f - g0);
    float pw = (p == 0.0f) ? 0.0f : (p * w);
    float one_m_pw = mad(-p, w, 1.0f);
    float inv_den = 1.0f / mad(pw, s - 1.0f, 1.0f);
    float sin_sq = saturate(lmul(-one_m_pw, inv_den) + 1.0f);
    float cos_sq = saturate(one_m_pw * inv_den);
    float ang_f = mad(asfloat(0x33800000u), (float)h.z, -trunc(q));
    float ang_w = (ang_f == 0.0f) ? ang_f : (ang_f - round(ang_f));
    float ang = ang_w * asfloat(0x40c90fdbu);
    float abs_w = abs(ang_w);
    float ca = (abs_w == 0.25f) ? 0.0f : cos(ang);
    float sa = (abs_w == 0.5f)  ? 0.0f : sin(ang);
    float r_sin = sqrt(sin_sq);
    return float4(ca * r_sin, sa * r_sin, sqrt(cos_sq), 1.0f);
}

float normal_aa_roughness(float3 n, float strength, float base_rough)
{
    float3 dx = ddx_coarse(n);
    float3 dy = ddy_coarse(n);
    float d2 = mad(dx.z, dx.z, mad(dx.x, dx.x, dx.y * dx.y))
             + mad(dy.z, dy.z, mad(dy.x, dy.x, dy.y * dy.y));
    float v = min(asfloat(0x3e3851ecu), (asfloat(0x3e22f983u) * d2) * (strength + 1.0f));
    return saturate(sqrt(v) + base_rough);
}

void frisvad_onb(float nx, float ny, float nz, out float3 t1, out float3 t2)
{
    float s = (nz >= 0.0f) ? 1.0f : -1.0f;
    float inv = 1.0f / (s + nz);
    bool nx0 = (nx == 0.0f);
    float nx_s = nx0 ? 0.0f : (nx * s);
    float nx2 = (nx0 || (nx_s == 0.0f)) ? 0.0f : ((nx * s) * nx);
    float a = lmul(inv, ny);
    float b = mad(nx2, inv, -1.0f);
    float c = lmul(a, nx);
    float d = mad(a, ny, -s);
    float e = (c == 0.0f) ? 0.0f : (c * s);
    t1 = float3(b, e, nx_s);
    t2 = float3(c, d, ny);
}

float encode_srgb_channel(float x)
{
    if (asfloat(0x3b4d2e1cu) < x) {
        return mad(exp2(asfloat(0x3ed55555u) * log2(x)), asfloat(0x3f870a3du), asfloat(0xbd6147aeu));
    }
    return asfloat(0x414eb852u) * x;
}

float4 pack_rgb9e5_bytes(float g_lo, float r_mid, float b_hi, uint extra_bits)
{
    float r = clamp(min(65000.0f, r_mid), 0.0f, 65408.0f);
    float g = clamp(min(65000.0f, g_lo),  0.0f, 65408.0f);
    float b = clamp(min(65000.0f, b_hi),  0.0f, 65408.0f);
    float mx = max(max(max(asfloat(0x37800000u), g), r), b);
    uint e_bits = (0x07804000u + asuint(mx)) & 0x7f800000u;
    float bias = asfloat(e_bits);
    uint packed = (((asuint(bias + b) << 18u) | ((e_bits << 4u) + 0x10000000u) | (asuint(bias + r) << 9u)) & 0xfffbfc00u)
                | (asuint(bias + g) & 510u)
                | extra_bits;
    return float4(
        asfloat(0x3b808081u) * (float)(packed & 255u),
        asfloat(0x3b808081u) * (float)((packed >> 8u) & 255u),
        asfloat(0x3b808081u) * (float)((packed >> 16u) & 255u),
        asfloat(0x3b808081u) * (float)(packed >> 24u));
}

PSOutput main(PSInput inp)
{
    // Dynamic helper-safe #2811 guard: svPos.x >= 0 for all viewport/helper pixels -> sign bit == 0.
    const uint ud_zero = asuint(inp.svPos.x) >> 31u;
    const uint4 ud2    = ud[2u + ud_zero];
    const uint tabA    = ud2.x;
    const uint tabB    = ud2.y;
    const uint tabC    = ud2.z;
    const uint tabA_w  = (tabA >> 5u) << 2u;
    const uint tabB_w  = (tabB >> 5u) << 2u;
    const uint tabC_w  = (tabC >> 5u) << 2u;
    const uint matOff  = ud[3u + ud_zero].z;

    // Step-0 verified table-backed CBVs replacing DirectConstant b128 (tabC[0]) & b129 (tabB[10]):
    const uint cb128_w              = WaveReadLaneFirst(table_word_w(tabC_w, 0u));
    const ByteAddressBuffer cb128_b = open_table_bab(cb128_w);
    const uint cb128_off            = cbv_base(cb128_w);

    const uint cb129_w              = WaveReadLaneFirst(table_word_w(tabB_w, 40u));
    const ByteAddressBuffer cb129_b = open_table_bab(cb129_w);
    const uint cb129_w0             = WaveReadLaneFirst(cbv_load(cb129_b, cbv_base(cb129_w), 0u));

    uint v14 = matOff + 48u;
    uint v15 = matOff + 32u;
    uint v16 = matOff + 40u;
    uint v17 = matOff + 52u;
    uint v18 = matOff + 68u;
    uint v19 = matOff + 12u;
    uint v20 = matOff + 16u;
    uint v21 = matOff + 20u;
    uint v22 = matOff + 36u;
    uint v23 = matOff + 60u;
    uint v26 = tabB_w + 8u;
    uint2 v29_r = t_tables.Load2(v26);
    float v30 = asfloat(v29_r.x);
    ByteAddressBuffer v37 = open_table_bab(asuint(v30));
    uint v45 = raw_shift_base(asuint(v30));
    uint v46 = 20u + v45;
    uint v47_r = v37.Load(v46);
    float v48 = asfloat(v47_r);
    uint v53 = tabA_w + 344u;
    uint v54_r = t_tables.Load(v53);
    float v55 = asfloat(v54_r);
    ByteAddressBuffer v62 = open_table_bab(asuint(v55));
    uint v68 = raw_shift_base(asuint(v55));
    uint2 v73_v = v62.Load2(raw_off(v68, v14));
    float v74 = asfloat(v73_v.x);
    uint v80_r = v62.Load(raw_off(v68, matOff));
    float v81 = asfloat(v80_r);
    uint v83 = matOff + 72u;
    uint v84 = matOff + 76u;
    uint v85 = matOff + 84u;
    uint3 v90_v = v62.Load3(raw_off(v68, v15));
    float v91 = asfloat(v90_v.x);
    float v98 = asfloat(v90_v.z);
    float v105 = asfloat(v73_v.y);
    uint3 v111_v = v62.Load3(raw_off(v68, v18));
    float v112 = asfloat(v111_v.x);
    uint3 v139_v = v62.Load3(raw_off(v68, v19));
    float v140 = asfloat(v139_v.x);
    float v147 = asfloat(v139_v.y);
    float v154 = asfloat(v139_v.z);
    uint v156 = asuint(v48) * 48u;
    float v162 = asfloat(v90_v.y);
    uint v168_r = v62.Load(raw_off(v68, v23));
    float v169 = asfloat(v168_r);
    uint v171 = v156 + 36u;
    uint v172 = tabA_w + 356u;
    uint v173_r = t_tables.Load(v172);
    float v174 = asfloat(v173_r);
    ByteAddressBuffer v181 = open_table_bab(asuint(v174));
    uint v187 = raw_shift_base(asuint(v174));
    uint v192_r = v181.Load(raw_off(v187, v171));
    float v193 = asfloat(v192_r);
    uint v203 = v156 | 12u;
    uint v208 = asuint(v193) >> 16u;
    bool v209 = cbv_load(cb128_b, cb128_off, 20u) == 0x3f800000u;
    uint v214_r = v181.Load(raw_off(v187, v203));
    float v215 = asfloat(v214_r);
    float v242 = mad(inp.tc6.w, 0.5f, 0.0f);
    Texture2D<float4> v247 = open_tex2d(asuint(v74));
    SamplerState v249 = SamplerDescriptorHeap[75u];
    float v250 = v209 ? inp.tc0.x : inp.tc0.z;
    float v251 = v209 ? inp.tc0.y : inp.tc0.w;
    float4 v252_s = v247.Sample(v249, float2(v250, v251));
    float v253 = v252_s.x;
    float v254 = v252_s.y;
    float v260 = asfloat(v111_v.y);
    float v267 = asfloat(v111_v.z);
    uint v273_r = v62.Load(raw_off(v68, v85));
    float v274 = asfloat(v273_r);
    float v287 = mad(inp.tc6.w, 0.5f, -trunc(v242));
    uint v363 = 255u & inp.col3;
    uint v364 = ubfe_u32(8u, 8u, inp.col3);
    float v366 = v287 - round(v287);
    float v368 = (v287 == 0.0f) ? v287 : v366;
    float v369 = v368 * asfloat(0x40c90fdbu);
    float v371 = abs(v368);
    float v373 = (v371 == 0.5f) ? 0.0f : sin(v369);
    float v389 = (v371 == 0.25f) ? 0.0f : cos(v369);
    bool v394 = (cb129_w0 & 8192u) != 0u;
    float v399 = mad(saturate(asfloat(0xbb008081u) + v253), 2.0f, -1.0f);
    float v400 = mad(saturate(asfloat(0xbb008081u) + v254), 2.0f, -1.0f);
    float cb128_0w = asfloat(cbv_load(cb128_b, cb128_off, 12u));
    float v406 = cb128_0w * v399;
    Texture2D<float4> v410 = open_tex2d(asuint(v105));
    SamplerState v412 = SamplerDescriptorHeap[67u];
    float v414 = v410.Sample(v412, float2(v250, v251)).w;
    Texture2D<float4> v417 = open_tex2d(asuint(v81));
    float4 v418_s = v417.Sample(v249, float2(v250, v251));
    float v419 = v418_s.x;
    float v421 = v418_s.y;
    float v423 = v418_s.z;
    Texture2D<float4> v426 = open_tex2d(asuint(v112));
    float4 v427_s = v426.Sample(v412, float2(v250, v251));
    float v428 = v427_s.x;
    float v429 = v427_s.y;
    float v430 = v427_s.z;
    float v431 = v427_s.w;
    float v434 = (v400 == 0.0f) ? 0.0f : (cb128_0w * v400);
    SamplerState v470 = SamplerDescriptorHeap[64u];
    float v472 = asfloat(t_tables.Load(tabA_w + 184u));
    uint v473 = v364 << 4u;
    float v475 = asfloat(v29_r.y);
    float v647 = 0.0f;
    float v648 = 0.0f;
    if (!v394) {
        uint v491 = raw_shift_base(asuint(v475));
        ByteAddressBuffer v494 = open_table_bab(asuint(v475));
        uint v498 = v494.Load((v473 + 8u) + v491) >> 16u;
        float v566 = 0.0f;
        float v567 = 0.0f;
        if (0u != v498) {
            uint v502 = v498 << 6u;
            uint v510 = raw_shift_base(asuint(v472));
            ByteAddressBuffer v513 = open_table_bab(asuint(v472));
            uint v515_r = v513.Load(min((v502 + 36u) + v510, 0x7fffffc0u));
            if (0u != v515_r) {
                uint4 v523_r = v513.Load4(min(v502 + v510, 0x7fffffc0u));
                float2 uv5 = decode_decal_uv(v523_r, inp);
                float4 v560_s = open_tex2d_nu(v515_r).Sample(v470, uv5);
                v566 = mad(v560_s.x, 2.0f, -1.0f);
                v567 = mad(v560_s.y, 2.0f, -1.0f);
            }
        }
        uint v572 = v494.Load(v473 + v491) >> 16u;
        float v642 = v566;
        float v643 = v567;
        if (0u != v572) {
            uint v576 = v572 << 6u;
            uint v584 = raw_shift_base(asuint(v472));
            ByteAddressBuffer v587 = open_table_bab(asuint(v472));
            uint v589_r = v587.Load(min((v576 + 36u) + v584, 0x7fffffc0u));
            if (0u != v589_r) {
                uint4 v597_r = v587.Load4(min(v576 + v584, 0x7fffffc0u));
                float2 uv6 = decode_decal_uv(v597_r, inp);
                float4 v634_s = open_tex2d_nu(v589_r).Sample(v470, uv6);
                v642 = mad(2.0f, v634_s.x, -1.0f + v566);
                v643 = mad(2.0f, v634_s.y, -1.0f + v567);
            }
        }
        v647 = v642;
        v648 = v643;
    }
    float v651 = 1.0f - asfloat(cbv_load(cb128_b, cb128_off, 244u));
    float v652 = 1.0f - v431;
    float v655 = saturate(v651 - v414);
    uint v667 = asuint(v215) >> 16u;
    float v670 = asfloat(t_tables.Load(tabA_w + 200u));
    ByteAddressBuffer v677 = open_table_bab(asuint(v670));
    float v686 = asfloat(v677.Load(308u + raw_shift_base(asuint(v670))));
    bool v689 = (cb129_w0 & 0x00010014u) == 0x00010014u;
    float v694 = asfloat(t_tables.Load(tabA_w + 56u));
    uint v696 = cb129_w0 & 4u;
    float v702 = asfloat(t_tables.Load(tabA_w + 340u));
    float v701 = asfloat(t_tables.Load(tabA_w + 320u));
    uint v705 = v473 + 4u;
    uint v715 = v667 << 5u;
    uint v1353 = 0u;
    uint v1354 = 0u;
    if (!v689) {
        uint v725 = raw_shift_base(asuint(v475));
        ByteAddressBuffer v728 = open_table_bab(asuint(v475));
        uint v732 = 65535u & v728.Load(v705 + v725);
        uint v733 = v732 << 6u;
        uint v740 = raw_shift_base(asuint(v472));
        ByteAddressBuffer v743 = open_table_bab(asuint(v472));
        uint v745_r = v743.Load(min(v733 + v740, 0x7fffffc0u));
        float2 uv7 = pick_decal_uv(v745_r, inp);
        ByteAddressBuffer v763 = open_table_bab(asuint(v694));
        uint v768_r = v763.Load(min((v715 | 24u) + raw_shift_base(asuint(v694)), 0x7fffffc0u));
        uint v819 = 0u;
        if ((v768_r & 0x00020000u) != 0u) {
            uint v775_r = t_tables.Load(tabB_w + 32u);
            ByteAddressBuffer v783 = open_table_bab(v775_r);
            uint v791_r = v783.Load(1024u + raw_shift_base(v775_r));
            uint v796 = (v791_r + v363) * 100u + 48u;
            uint v810_r = open_table_bab(asuint(v702)).Load(raw_off(raw_shift_base(asuint(v702)), v796));
            v819 = (((v810_r >> 3u) & 1u) == 1u) ? 0xffffffffu : 0u;
        }
        uint v820 = v208 * 1580u;
        ByteAddressBuffer v826 = open_table_bab(asuint(v701));
        uint v831 = raw_shift_base(asuint(v701));
        float v835 = asfloat(v826.Load(min((v820 + 956u) + v831, 0x7fffffc0u)));
        float v839 = asfloat(v826.Load(min((v820 + 484u) + v831, 0x7fffffc0u)));
        float v844 = v835 * v839;
        float4 v855_s = open_tex2d(asuint(v260)).Sample(v412, float2(v844 * inp.tc0.z, v844 * inp.tc0.w));
        float v856 = v855_s.x;
        float v857 = v855_s.y;
        float v858 = v855_s.z;
        bool v860 = (cb129_w0 & 0x00010000u) != 0u;
        float v918 = 0.0f, v919 = 0.0f, v920 = 0.0f;
        if (!v860) {
            float v895 = asfloat(v826.Load(min((v820 + 488u) + v831, 0x7fffffc0u)));
            float v899 = v835 * v895;
            float4 v912_s = open_tex2d(asuint(v162)).Sample(v412, float2(v899 * inp.tc1.x, v899 * inp.tc1.y));
            v918 = v912_s.x;
            v919 = v912_s.y;
            v920 = v912_s.z;
        }
        bool v921 = v696 != 0u;
        uint v936 = 0u, v937 = 0u, v938 = 0u;
        if (!v921) {
            float4 v927_s = open_tex2d(asuint(v154)).Sample(v412, inp.tc2);
            v936 = asuint(v927_s.x);
            v937 = asuint(v927_s.y);
            v938 = asuint(v927_s.z);
        }
        uint3 v943_r = v826.Load3(min((v820 + 528u) + v831, 0x7fffffc0u));
        float v944 = asfloat(v943_r.x), v945 = asfloat(v943_r.y), v946 = asfloat(v943_r.z);
        uint2 v950_r = v826.Load2(min((v820 + 496u) + v831, 0x7fffffc0u));
        float v951 = asfloat(v950_r.x), v952 = asfloat(v950_r.y);
        uint4 v955_r = v826.Load4(min((v820 + 512u) + v831, 0x7fffffc0u));
        float v956 = asfloat(v955_r.x), v957 = asfloat(v955_r.y), v958 = asfloat(v955_r.z), v959 = asfloat(v955_r.w);
        float v965 = ((v856 == 0.0f) || (0xffffffffu == v819)) ? 0.0f : v856;
        uint4 v984_r = v826.Load4(min((v820 + 828u) + v831, 0x7fffffc0u));
        float v985 = asfloat(v984_r.x), v986 = asfloat(v984_r.y), v987 = asfloat(v984_r.z), v988 = asfloat(v984_r.w);
        uint4 v992_r = v826.Load4(min((v820 + 844u) + v831, 0x7fffffc0u));
        float v993 = asfloat(v992_r.x), v994 = asfloat(v992_r.y), v995 = asfloat(v992_r.z), v996 = asfloat(v992_r.w);
        float v999  = saturate(mad(-v944, 1.0f, inp.col1.x) * (1.0f / (v945 - v944)));
        float v1002 = saturate(mad(-v951, 1.0f, inp.col1.x) * (1.0f / (v952 - v951)));
        float v1006 = saturate(mad(-v958, 1.0f, inp.col1.x) * (1.0f / (v959 - v958)));
        float v1012 = saturate(mad(-v956, 1.0f, inp.col1.x) * (1.0f / (v957 - v956)));
        float v1010 = (v999 * v999) * mad(v999, -2.0f, 3.0f);
        float v1017 = (v1002 * v1002) * (-2.0f * v1002 + 3.0f);
        float v1020 = (v1006 * v1006) * mad(v1006, -2.0f, 3.0f);
        float v1022 = (v1012 * v1012) * mad(v1012, -2.0f, 3.0f);
        uint4 v1032_r = v826.Load4(min((v820 + 392u) + v831, 0x7fffffc0u));
        float v1033 = asfloat(v1032_r.x), v1034 = asfloat(v1032_r.y), v1035 = asfloat(v1032_r.z), v1036 = asfloat(v1032_r.w);
        float v1040 = asfloat(v826.Load(min((v820 + 352u) + v831, 0x7fffffc0u)));
        float v1047 = exp2(lmul(v986, log2(v1010)));
        float v1058 = exp2(lmul(v988, log2(v1020)));
        float v1063 = exp2(lmul(v994, log2(v1022)));
        float v1069 = exp2(lmul(v996, log2(v1017)));
        float v1085 = lmul(v1033, lmul(v985, lmul(v1047, v856)));
        float v1098 = max(v1085, v1040 * v965);
        float v1123 = lmul(v1035, lmul(v993, lmul(v1063, v858)));
        float v1129 = lmul(v1036, lmul(v995, lmul(v1069, v858)));
        float v1135 = lmul(v1034, lmul(v987, lmul(v1058, v857)));
        float v1164 = 0.0f, v1166 = 0.0f;
        uint v1165 = 0u;
        if (!v860) {
            float v1142 = saturate((0.5f - inp.col1.y) * 2.0f);
            float v1145 = saturate((-0.75f + inp.col1.y) * 4.0f);
            float v1149 = saturate((inp.col1.y - 0.5f) * 2.0f);
            v1165 = asuint(v1142 * (-0.5f + v918));
            v1166 = (v1145 == 0.0f) ? 0.0f : (v1145 * (-0.5f + v919));
            v1164 = (v1149 == 0.0f) ? 0.0f : (v1149 * (-0.5f + v920));
        }
        float v1202 = 0.0f, v1203 = 0.0f;
        if (!v921) {
            uint2 v1172_r = v826.Load2(min((v820 + 736u) + v831, 0x7fffffc0u));
            uint v1183 = (v1172_r.x == 2u) ? v938 : ((v1172_r.x == 1u) ? v937 : v936);
            uint v1187 = (v1172_r.y == 2u) ? v938 : ((v1172_r.y == 1u) ? v937 : v936);
            float v1186 = saturate((inp.col1.z - 0.5f) * 2.0f);
            float v1190 = saturate((0.5f - inp.col1.z) * 2.0f);
            v1203 = (v1186 == 0.0f) ? 0.0f : ((-0.5f + asfloat(v1183)) * v1186);
            v1202 = (v1190 == 0.0f) ? 0.0f : ((-0.5f + asfloat(v1187)) * v1190);
        }
        float v1209 = asfloat(v826.Load(min((v820 + 552u) + v831, 0x7fffffc0u)));
        uint2 v1214_r = v826.Load2(min((v820 + 440u) + v831, 0x7fffffc0u));
        float v1215 = asfloat(v1214_r.x), v1216 = asfloat(v1214_r.y);
        uint4 v1220_r = v826.Load4(min((v820 + 412u) + v831, 0x7fffffc0u));
        float v1221 = asfloat(v1220_r.x), v1222 = asfloat(v1220_r.y), v1223 = asfloat(v1220_r.z), v1224 = asfloat(v1220_r.w);
        float v1230 = saturate(mad(1.0f - v421, inp.col1.z, -v1209) * (1.0f / (1.0f - v1209)));
        float v1259 = max(max(v1098, v1216 * v1230), max(v1135, v1123));
        float v1268 = saturate(mad(v1224, v1164, mad(v1223, v1166, mad(v1222, asfloat(v1165), mad(v1215, v1202, mad(v1221, v1203, v1259))))));
        bool v1272 = ((cb129_w0 & 0x00020000u) != 0u) || (0u == v732);
        uint v1319 = asuint(v1268);
        if (!v1272) {
            uint v1277_r = v743.Load(min((v733 + 36u) + v740, 0x7fffffc0u));
            if (0u != v1277_r) {
                uint3 v1286_r = v743.Load3(min((v733 + 4u) + v740, 0x7fffffc0u));
                float2 uv13 = xform_decal_uv(uv7, v1286_r);
                float v1312 = open_tex2d_nu(v1277_r).Sample(v470, uv13).x;
                v1319 = asuint(saturate(mad(v1312, 2.0f, -1.0f + v1268)));
            }
        }
        float v1328 = max(asfloat(v1319), v1129);
        uint2 v1331_r = v826.Load2(min((v820 + 700u) + v831, 0x7fffffc0u));
        float v1332 = asfloat(v1331_r.x), v1333 = asfloat(v1331_r.y);
        v1353 = asuint(lmul(v946, v1129));
        v1354 = asuint(lmul(v946, mad(v1333 - v1332, v1328, v1332)));
    }
    bool v1356 = (cb129_w0 & 16384u) != 0u;
    float v1462 = v647;
    float v1463 = v648;
    uint v1465 = 0u;
    uint v1466 = 0u;
    if (!v1356) {
        uint v1364 = raw_shift_base(asuint(v475));
        ByteAddressBuffer v1367 = open_table_bab(asuint(v475));
        uint v1371 = v1367.Load(v705 + v1364) >> 16u;
        if (0u != v1371) {
            uint v1375 = v1371 << 6u;
            uint v1383 = raw_shift_base(asuint(v472));
            ByteAddressBuffer v1386 = open_table_bab(asuint(v472));
            uint v1388_r = v1386.Load(min((v1375 + 36u) + v1383, 0x7fffffc0u));
            if (0u != v1388_r) {
                uint4 v1396_r = v1386.Load4(min(v1375 + v1383, 0x7fffffc0u));
                float2 uv14 = decode_decal_uv(v1396_r, inp);
                float4 v1434_s = open_tex2d_nu(v1388_r).Sample(v470, uv14);
                float v1440 = saturate((v1434_s.z - 0.5f) * 2.0f);
                float v1443 = saturate(v1434_s.z + v1434_s.z);
                bool v1447 = (asfloat(0x3f666666u) > v1440) && (asfloat(0x3dcccccdu) < v1440);
                v1462 = v1447 ? mad(2.0f, v1434_s.x, -1.0f + v647) : v647;
                v1463 = v1447 ? mad(2.0f, v1434_s.y, -1.0f + v648) : v648;
                v1465 = asuint(v1443);
                v1466 = asuint(v1440);
            }
        }
    }
    uint v1467 = v208 * 1580u;
    ByteAddressBuffer v1472 = open_table_bab(asuint(v701));
    uint v1477 = raw_shift_base(asuint(v701));
    float v1481 = asfloat(v1472.Load(min((v1467 + 956u) + v1477, 0x7fffffc0u)));
    bool v1483 = (cb129_w0 & 512u) != 0u;
    bool v1484 = !v1483;
    uint v1486_r = t_tables.Load(tabB_w + 32u);
    uint v1502_r = open_table_bab(v1486_r).Load(1024u + raw_shift_base(v1486_r));
    uint v1509 = v1502_r + v363;
    bool v1511 = asfloat(cbv_load(cb128_b, cb128_off, 212u)) != 0.0f;
    uint v1512 = v1509 * 100u;
    uint v1520 = raw_shift_base(asuint(v702));
    ByteAddressBuffer v1525 = open_table_bab(asuint(v702));
    uint v1527_r = v1525.Load(raw_off(v1520, v1512 + 20u));
    uint v1535_r = v1525.Load(raw_off(v1520, v1512 + 36u));
    uint v1538 = v1511 ? asuint(v406) : 0u;
    uint v1539 = v1511 ? asuint(v434) : 0u;
    float v1541 = mad(v1481, f16tof32(v1527_r), 0.0f);
    float v1543 = mad(v1481, f16tof32(v1535_r), 0.0f);
    float v1581 = mad(asfloat(0x3b808081u), (float)((v1527_r >> 16u) & 255u), v1541 * inp.tc0.z);
    float v1608 = mad(asfloat(0x3b808081u), (float)((v1535_r >> 16u) & 255u), v1543 * inp.tc0.z);
    float v1610 = mad(asfloat(0x3b808081u), (float)(v1535_r >> 24u), v1543 * inp.tc0.w);
    float v1612 = mad(asfloat(0x3b808081u), (float)(v1527_r >> 24u), v1541 * inp.tc0.w);
    uint v1614 = v1512 + 48u;
    Texture2D<float4> v1618 = open_tex2d(asuint(v98));
    float v2176 = v1462;
    float v2177 = v1463;
    uint v2178 = v1538;
    uint v2179 = v1539;
    uint v2180 = 0u;
    float v2181 = 0.0f;
    float v2185 = 0.0f, v2186 = 0.0f, v2187 = 0.0f;
    uint v2188 = v1466;
    float v2189 = 0.0f;
    if (!v1483) {
        uint v1623_r = v1525.Load(raw_off(v1520, v1614));
        bool v1630 = ((1u & v1623_r) == 1u) ? !(1.0f > asfloat(v1354)) : true;
        if (!v1630) {
            uint3 v1637_v = v1525.Load3(raw_off(v1520, v1512 + 24u));
            uint v1661_r  = v1525.Load(raw_off(v1520, v1512 + 52u));
            uint2 v1669_v = v1525.Load2(raw_off(v1520, v1512 + 64u));
            uint3 v1685_v = v1525.Load3(raw_off(v1520, v1512 + 80u));
            float4 v1704_s = v1618.Sample(v412, float2(v1608, v1610));
            float v1712 = asfloat(v1472.Load(min((v1467 + 544u) + v1477, 0x7fffffc0u)));
            float v1738 = (float)(v1637_v.x & 255u);
            float v1715 = (float)((v1637_v.x >> 8u) & 255u);
            float v1747 = (float)((v1637_v.x >> 16u) & 255u);
            float v1733 = (float)(v1637_v.y & 255u);
            float v1719 = (float)((v1637_v.y >> 8u) & 255u);
            float v1731 = (float)((v1637_v.y >> 16u) & 255u);
            float v1725 = (float)(v1637_v.z & 255u);
            float v1723 = (float)((v1637_v.z >> 8u) & 255u);
            float v1728 = (float)((v1637_v.z >> 16u) & 255u);
            float v1740 = mad(inp.col0.x, asfloat(0x3b808081u), 0.0f);
            float v1751 = mad(inp.col0.y, asfloat(0x3b808081u), 0.0f);
            float v1779 = mad(inp.col0.z, asfloat(0x3b808081u), 0.0f);
            float v1810 = 100.0f * (1.0f / max(asfloat(0x3a83126fu), asfloat(0x3ac9925du) * (v1725 * v1725)));
            float v1811 = 100.0f * (1.0f / max(asfloat(0x3a83126fu), asfloat(0x3ac9925du) * (v1723 * v1723)));
            float v1828 = 100.0f * (1.0f / max(asfloat(0x3a83126fu), asfloat(0x3ac9925du) * (v1728 * v1728)));
            float v1782 = saturate(v1740 * mad(v1738, v1704_s.x, v1733));
            float v1784 = saturate(v1751 * mad(v1715, v1704_s.y, v1719));
            float v1788 = saturate(v1779 * mad(v1747, v1704_s.z, v1731));
            float v1846 = saturate(exp2(log2(v1782) * v1810));
            float v1840 = saturate(exp2(log2(v1784) * v1811));
            float v1854 = saturate(exp2(log2(v1788) * v1828));
            float v1805 = (float)(v1669_v.x & 255u);
            float v1832 = (float)((v1669_v.x >> 8u) & 255u);
            float v1835 = (float)((v1669_v.x >> 16u) & 255u);
            float v1799 = (float)(v1669_v.x >> 24u);
            float v1802 = (float)(v1669_v.y & 255u);
            float v1761 = (float)((v1669_v.y >> 8u) & 255u);
            float v1820 = (float)((v1669_v.y >> 16u) & 255u);
            float v1790 = (float)(v1669_v.y >> 24u);
            float v1867 = (float)(v1685_v.x & 255u);
            float v1797 = (float)((v1685_v.x >> 8u) & 255u);
            float v1870 = (float)((v1685_v.x >> 16u) & 255u);
            float v1848 = (float)(v1685_v.x >> 24u);
            float v1838 = (float)(v1685_v.y & 255u);
            float v1793 = (float)((v1685_v.y >> 8u) & 255u);
            float v1858 = (float)((v1685_v.y >> 16u) & 255u);
            float v1822 = (float)(v1685_v.y >> 24u);
            float v1813 = (float)(v1685_v.z & 255u);
            float v1816 = (float)((v1685_v.z >> 8u) & 255u);
            float v1826 = (float)((v1685_v.z >> 16u) & 255u);
            float v1852 = (float)(v1685_v.z >> 24u);
            float v1872 = saturate((asfloat(0x437effffu) * (1.0f / v1832)) * mad(asfloat(0xbb808081u), v1805, v1846));
            float v1875 = saturate((asfloat(0x437effffu) * (1.0f / v1761)) * mad(asfloat(0xbb808081u), v1802, v1840));
            float v1884 = saturate(mad(asfloat(0xbb808081u), v1820, v1854) * (asfloat(0x437effffu) * (1.0f / v1790)));
            float v1887 = saturate((v1840 + v1846) + v1854);
            float v1879 = f16tof32(v1661_r);
            float v1894 = saturate(mad(v1879, v423, -(asfloat(0x3b808081u) * v1835)) * (asfloat(0x437effffu) * (1.0f / v1799)));
            float v1909 = saturate(v1894 + saturate((v1875 + v1872) + v1884));
            float v1878 = mad(asfloat(0xbb808081u), v1867, v1846);
            float v1900 = (v1878 == 0.0f) ? 0.0f : ((asfloat(0x437effffu) * (1.0f / v1797)) * v1878);
            float v1877 = mad(asfloat(0xbb808081u), v1838, v1840);
            float v1904 = (v1877 == 0.0f) ? 0.0f : ((asfloat(0x437effffu) * (1.0f / v1793)) * v1877);
            float v1890 = mad(asfloat(0xbb808081u), v1858, v1854);
            float v1914 = (v1890 == 0.0f) ? 0.0f : (v1890 * (asfloat(0x437effffu) * (1.0f / v1822)));
            float v1916 = saturate(v1904 * (asfloat(0x437effffu) * (1.0f / v1816)));
            float v1918 = saturate(v1900 * (asfloat(0x437effffu) * (1.0f / v1813)));
            float v1935 = saturate(v1914 * (asfloat(0x437effffu) * (1.0f / v1826)));
            float v1931 = lmul(mad(v1879, v423, -(asfloat(0x3b808081u) * v1870)), asfloat(0x437effffu) * (1.0f / v1848));
            float v1943 = saturate(v1931 * (asfloat(0x437effffu) * (1.0f / v1852)));
            float v1954 = max(saturate((v1916 + v1918) + v1935), v1943);
            float v1940 = v1712 * max(asfloat(v1466), v1909);
            float v1959 = saturate(v1940);
            v2181 = v1954;
            v2188 = asuint(v1940);
            v2189 = v1959;
            if (0u != asuint(v1887)) {
                bool v1964 = (0x00020000u & v1623_r) == 0u;
                uint v1965 = v1512 + 40u;
                if (v1964) {
                    float v1992 = max(abs(ddx_coarse(v1608)), abs(ddy_coarse(v1608)));
                    float v2006 = max(abs(ddx_coarse(v1610)), abs(ddy_coarse(v1610)));
                    float v2008 = sqrt(mad(v2006, v2006, v1992 * v1992));
                    float4 v2010_s = v1618.Sample(v412, float2(v2008 + v1608, v1610));
                    float4 v2016_s = v1618.Sample(v412, float2(v1608, v2008 + v1610));
                    uint v2024_r = v1525.Load(raw_off(v1520, v1965));
                    float v2027 = 1.0f / (asfloat(0x38d1b717u) + v2008);
                    float v2049 = (float)((v2024_r >> 16u) & 255u);
                    float v2057 = (float)(v2024_r >> 24u);
                    float v2083 = asfloat(0x437effffu) * (1.0f / (v2057 - v2049));
                    float v2065 = saturate(exp2(log2(saturate(v1751 * mad(v1715, v2010_s.y, v1719))) * v1811));
                    float v2069 = saturate(exp2(log2(saturate(v1740 * mad(v1738, v2010_s.x, v1733))) * v1810));
                    float v2071 = saturate(exp2(log2(saturate(v1779 * mad(v1747, v2010_s.z, v1731))) * v1828));
                    float v2073 = saturate(exp2(log2(saturate(v1751 * mad(v1715, v2016_s.y, v1719))) * v1811));
                    float v2076 = saturate(exp2(log2(saturate(v1740 * mad(v1738, v2016_s.x, v1733))) * v1810));
                    float v2079 = saturate(exp2(log2(saturate(v1779 * mad(v1747, v2016_s.z, v1731))) * v1828));
                    float v2088 = saturate(mad(asfloat(0xbb808081u), v2049, v1887) * v2083);
                    float v2090 = saturate(mad(asfloat(0xbb808081u), v2049, saturate((v2065 + v2069) + v2071)) * v2083);
                    float v2094 = saturate(mad(asfloat(0xbb808081u), v2049, saturate((v2073 + v2076) + v2079)) * v2083);
                    float v2092 = v2090 - v2088;
                    float v2100 = v2094 - v2088;
                    float v2106 = (v2100 == 0.0f) ? 0.0f : ((asfloat(0x3c23d70bu) * v2027) * v2100);
                    float v2111 = lmul(10.0f * v2092, asfloat(0x3a83126fu) * v2027);
                    float v2112 = f16tof32(v2024_r);
                    v2176 = mad(v2111, v2112, v1462);
                    v2177 = mad(v2106, v2112, v1463);
                    v2178 = asuint(mad(v2111, v2112, v1511 ? v406 : 0.0f));
                    v2179 = asuint(mad(v2106, v2112, v1511 ? v434 : 0.0f));
                } else {
                    uint v2139_r = v1525.Load(raw_off(v1520, v1965));
                    float v2144 = (float)((v2139_r >> 16u) & 255u);
                    float v2146 = (float)(v2139_r >> 24u);
                    float v2152 = saturate(mad(asfloat(0xbb808081u), v2144, v1887) * (asfloat(0x437effffu) * (1.0f / (v2146 - v2144))));
                    v2180 = asuint(mad(v2152, -f16tof32(v2139_r), 0.0f));
                }
            }
        }
    }
    bool v2191 = (cb129_w0 & 256u) != 0u;
    bool v2192 = !v2191;
    float v2194 = 1.0f - asfloat(v2188);
    uint v2406 = v1465;
    uint v2413 = 0u;
    if (!v2191) {
        uint v2198_r = v1525.Load(raw_off(v1520, v1614));
        bool v2205 = ((1u & v2198_r) == 1u) ? !(1.0f > v2189) : true;
        if (!v2205) {
            uint3 v2215_v = v1525.Load3(raw_off(v1520, v1512 + 8u));
            uint v2243_r  = v1525.Load(raw_off(v1520, v1512 + 72u));
            float v2252 = asfloat(v1472.Load(min((v1467 + 548u) + v1477, 0x7fffffc0u)));
            float4 v2257_s = open_tex2d(asuint(v267)).Sample(v412, float2(v1581, v1612));
            float4 v2262_s = v1618.Sample(v412, float2(v1608, v1610));
            bool v2266 = ((v2198_r >> 1u) & 1u) == 1u;
            float3 s22 = v2266 ? v2262_s.xyz : v2257_s.xyz;
            float v2268 = (float)(v2215_v.x & 255u);
            float v2309 = (float)((v2215_v.x >> 8u) & 255u);
            float v2312 = (float)((v2215_v.x >> 16u) & 255u);
            float v2270 = (float)(v2215_v.y & 255u);
            float v2320 = (float)((v2215_v.y >> 8u) & 255u);
            float v2323 = (float)((v2215_v.y >> 16u) & 255u);
            float v2272 = (float)(v2215_v.z & 255u);
            float v2275 = (float)((v2215_v.z >> 8u) & 255u);
            float v2278 = (float)((v2215_v.z >> 16u) & 255u);
            float v2236 = asfloat(0x3b808081u) * mad(inp.col0.z, 1.0f, inp.col0.y);
            float v2247 = mad(inp.col0.y, asfloat(0x3b808081u), 0.0f);
            float v2237 = mad(inp.col0.z, asfloat(0x3b808081u), 0.0f);
            float v2290 = (float)((v2243_r >> 16u) & 255u);
            float v2316 = saturate(mad(-v2236, v2290, inp.col0.x));
            float v2333 = saturate((asfloat(0x3b808081u) * mad(v2268, s22.x, v2270)) * v2316);
            float v2340 = saturate(v2247 * mad(v2309, s22.y, v2320));
            float v2342 = saturate(v2237 * mad(v2312, s22.z, v2323));
            float v2344 = 100.0f * (1.0f / max(asfloat(0x3a83126fu), asfloat(0x3ac9925du) * (v2272 * v2272)));
            float v2346 = 100.0f * (1.0f / max(asfloat(0x3a83126fu), asfloat(0x3ac9925du) * (v2275 * v2275)));
            float v2348 = 100.0f * (1.0f / max(asfloat(0x3a83126fu), asfloat(0x3ac9925du) * (v2278 * v2278)));
            float v2354 = saturate(exp2(log2(v2333) * v2344));
            float v2357 = saturate(exp2(log2(v2340) * v2346));
            float v2359 = saturate(exp2(log2(v2342) * v2348));
            float v2374 = max(asfloat(v1465), saturate((v2357 + v2354) + v2359));
            float v2378 = (float)(v2243_r & 255u);
            float v2366 = (float)((v2243_r >> 8u) & 255u);
            float v2382 = saturate(mad(asfloat(0xbb808081u), v2378, v2374) * (asfloat(0x437effffu) * (1.0f / v2366)));
            v2406 = asuint(v2374);
            v2413 = asuint(v2252 * (v2382 * v2194));
        }
    }
    bool v2415 = (cb129_w0 & 4096u) != 0u;
    float v2418 = v2194 - asfloat(v2413);
    SamplerState v2421 = SamplerDescriptorHeap[71u];
    uint v3602 = 0u, v3603 = 0u, v3604 = 0u, v3605 = 0u;
    float v3606 = 0.0f, v3607 = v430, v3608 = 0.0f;
    uint v3615 = v1354, v3616 = v2188, v3617 = asuint(v2418), v3618 = v2413;
    uint v3619 = 0u, v3620 = 0u, v3621 = 0u, v3622 = 0x3f800000u;
    if (!v2415) {
        // Decal pass 1 (v473 + 8u)
        uint v2986 = 0u, v2987 = 0u, v2988 = 0u, v2989 = 0u;
        float v2990 = 0.0f, v2991 = v430, v2992 = 0.0f;
        uint v2993 = asuint(v2418), v2994 = 0x3f800000u;
        uint v2998 = v1354, v3002 = v2188, v3003 = asuint(v2418), v3004 = v2413;
        uint v3005 = 0u, v3006 = 0u, v3007 = 0u, v3008 = 0x3f800000u;
        {
            uint v2430 = raw_shift_base(asuint(v475));
            ByteAddressBuffer v2433 = open_table_bab(asuint(v475));
            uint v2437 = 65535u & v2433.Load((v473 + 8u) + v2430);
            if (0u != v2437) {
                uint v2441 = v2437 << 6u;
                uint v2448 = raw_shift_base(asuint(v472));
                ByteAddressBuffer v2451 = open_table_bab(asuint(v472));
                uint4 v2453_r = v2451.Load4(min(v2441 + v2448, 0x7fffffc0u));
                float2 uv24 = decode_decal_uv(v2453_r, inp);
                if (uv24.x > 0.0f && uv24.x < 1.0f && uv24.y > 0.0f && uv24.y < 1.0f) {
                    uint v2499_r = v2451.Load(min((v2441 + 36u) + v2448, 0x7fffffc0u));
                    bool v2502 = (0u != v2499_r);
                    if (v2502) {
                        float4 v2508_s = open_tex2d_nu(v2499_r).Sample(v2421, uv24);
                        float v2509 = v2508_s.x, v2510 = v2508_s.y, v2511 = v2508_s.z, v2512 = v2508_s.w;
                        float v2517 = asfloat(v2451.Load(min((v2441 + 48u) + v2448, 0x7fffffc0u)));
                        uint v2526 = min((v2441 + 16u) + v2448, 0x7fffffc0u);
                        uint v2538 = min((v2441 + 32u) + v2448, 0x7fffffc0u);
                        uint v2824, v2825, v2826, v2827;
                        float v2828, v2829, v2830, v2831;
                        if (0.0f != v2517) {
                            uint4 v2529_r = v2451.Load4(v2526);
                            uint v2539_r  = v2451.Load(v2538);
                            float f0 = asfloat(0x3b808081u);
                            float a0 = f0 * (float)(v2529_r.y >> 24u);
                            float a1 = f0 * (float)(v2529_r.z >> 24u);
                            float a2 = f0 * (float)(v2529_r.w >> 24u);
                            float3 c0 = (f0 * v2509) * float3((float)(v2529_r.y & 255u), (float)((v2529_r.y >> 8u) & 255u), (float)((v2529_r.y >> 16u) & 255u)) * a0;
                            float3 c1 = (f0 * v2510) * float3((float)(v2529_r.z & 255u), (float)((v2529_r.z >> 8u) & 255u), (float)((v2529_r.z >> 16u) & 255u)) * a1;
                            float3 c2 = (f0 * v2511) * float3((float)(v2529_r.w & 255u), (float)((v2529_r.w >> 8u) & 255u), (float)((v2529_r.w >> 16u) & 255u)) * a2;
                            float w0 = f0 * (float)(v2539_r & 255u);
                            float w1 = f0 * (float)((v2539_r >> 8u) & 255u);
                            float w2 = f0 * (float)((v2539_r >> 16u) & 255u);
                            float3 em = mad(w2, c2, mad(w1, c1, w0 * c0));
                            float3 al = c0 + c1 + c2;
                            float rough_acc = mad((float)((v2529_r.x >> 16u) & 255u), a2 * v2511,
                                              mad((float)((v2529_r.x >> 8u) & 255u), a1 * v2510, (float)(v2529_r.x & 255u) * (a0 * v2509)));
                            float v2722 = v2418 * v2512;
                            v2825 = asuint(v2722 * em.x);
                            v2824 = asuint(v2722 * em.y);
                            v2827 = asuint(v2722 * em.z);
                            v2826 = asuint((f0 * v2418) * (v2512 * rough_acc));
                            v2828 = saturate(al.x * v2512);
                            v2829 = saturate(al.y * v2512);
                            v2830 = saturate(al.z * v2512);
                            v2831 = saturate(mad(a2, v2511, mad(a1, v2510, a0 * v2509)) * v2512);
                        } else {
                            uint v2775_r = v2451.Load(v2526);
                            uint v2779_r = v2451.Load(v2538);
                            float v2785 = v2509 * v2512, v2788 = v2510 * v2512, v2792 = v2511 * v2512;
                            float v2805 = asfloat(0x3b808081u) * (float)(v2779_r & 255u);
                            v2825 = asuint(v2805 * v2785);
                            v2824 = asuint(v2805 * v2788);
                            v2827 = asuint(v2805 * v2792);
                            v2826 = asuint((asfloat(0x3b808081u) * v2512) * (float)(v2775_r & 255u));
                            v2828 = v2785;
                            v2829 = v2788;
                            v2830 = v2792;
                            v2831 = v2512;
                        }
                        float v2832 = 1.0f - v2831;
                        uint v2840 = (v2453_r.x << 16u) >> 24u;
                        uint v2853 = (v2840 > 2u) ? asuint(v2832 * asfloat(v1354)) : v1354;
                        uint v2860 = (v2840 > 1u) ? asuint(v2832 * asfloat(v2188)) : v2188;
                        uint v2861 = (v2840 > 1u) ? asuint(v2832 * asfloat(v2413)) : v2413;
                        bool v2862 = (v2840 != 0u);
                        float v2867 = (1.0f - asfloat(v2860)) - asfloat(v2861);
                        v2986 = v2824;
                        v2987 = v2825;
                        v2988 = v2826;
                        v2989 = v2827;
                        v2993 = asuint(v2867);
                        v2994 = v2862 ? asuint(v2832) : 0x3f800000u;
                        v2998 = v2853;
                        v3002 = v2860;
                        v3003 = v2862 ? asuint(v2867 * v2832) : asuint(v2867);
                        v3004 = v2861;
                        v3005 = asuint((v2831 * v2830) * v2867);
                        v3006 = asuint((v2831 * v2828) * v2867);
                        v3007 = asuint((v2831 * v2829) * v2867);
                        v3008 = v2862 ? 0x3f800000u : asuint(v2832);
                    }
                    uint v2921_r = v2451.Load(min((v2441 + 40u) + v2448, 0x7fffffc0u));
                    if (0u != v2921_r) {
                        float4 v2930_s = open_tex2d_nu(v2921_r).Sample(v470, uv24);
                        float v2944 = (v2502 ? asfloat(v3008) : v2930_s.w) * asfloat(v2993);
                        v2992 = v2944 * v2930_s.x;
                        v2990 = v2944 * v2930_s.y;
                        v2991 = mad(v2944, v2930_s.z - v430, v430);
                    }
                }
            }
        }
        // Decal pass 2 (v473 + 0u)
        v3602 = v2986; v3603 = v2987; v3604 = v2988; v3605 = v2989;
        v3606 = v2990; v3607 = v2991; v3608 = v2992;
        v3615 = v2998; v3616 = v3002; v3617 = v3003; v3618 = v3004;
        v3619 = v3005; v3620 = v3006; v3621 = v3007; v3622 = v3008;
        {
            uint v3015 = raw_shift_base(asuint(v475));
            ByteAddressBuffer v3018 = open_table_bab(asuint(v475));
            uint v3022 = 65535u & v3018.Load(v473 + v3015);
            if (0u != v3022) {
                uint v3026 = v3022 << 6u;
                uint v3033 = raw_shift_base(asuint(v472));
                ByteAddressBuffer v3036 = open_table_bab(asuint(v472));
                uint4 v3038_r = v3036.Load4(min(v3026 + v3033, 0x7fffffc0u));
                float2 uv30 = decode_decal_uv(v3038_r, inp);
                if (uv30.x > 0.0f && uv30.x < 1.0f && uv30.y > 0.0f && uv30.y < 1.0f) {
                    uint v3085_r = v3036.Load(min((v3026 + 36u) + v3033, 0x7fffffc0u));
                    bool v3088 = (0u != v3085_r);
                    uint v3534 = 0u, v3536 = v2993;
                    if (v3088) {
                        float4 v3094_s = open_tex2d_nu(v3085_r).Sample(v2421, uv30);
                        float v3095 = v3094_s.x, v3096 = v3094_s.y, v3097 = v3094_s.z, v3099 = v3094_s.w;
                        float v3105 = asfloat(v3036.Load(min((v3026 + 48u) + v3033, 0x7fffffc0u)));
                        uint v3119 = min((v3026 + 16u) + v3033, 0x7fffffc0u);
                        uint v3116 = min((v3026 + 32u) + v3033, 0x7fffffc0u);
                        uint v3429, v3432;
                        float v3430, v3431, v3433, v3434, v3435, v3436;
                        if (0.0f != v3105) {
                            uint4 v3122_r = v3036.Load4(v3119);
                            uint v3131_r  = v3036.Load(v3116);
                            float f0 = asfloat(0x3b808081u);
                            float a0 = f0 * (float)(v3122_r.y >> 24u);
                            float a1 = f0 * (float)(v3122_r.z >> 24u);
                            float a2 = f0 * (float)(v3122_r.w >> 24u);
                            float3 c0 = (f0 * v3095) * float3((float)(v3122_r.y & 255u), (float)((v3122_r.y >> 8u) & 255u), (float)((v3122_r.y >> 16u) & 255u)) * a0;
                            float3 c1 = (f0 * v3096) * float3((float)(v3122_r.z & 255u), (float)((v3122_r.z >> 8u) & 255u), (float)((v3122_r.z >> 16u) & 255u)) * a1;
                            float3 c2 = (f0 * v3097) * float3((float)(v3122_r.w & 255u), (float)((v3122_r.w >> 8u) & 255u), (float)((v3122_r.w >> 16u) & 255u)) * a2;
                            float w0 = f0 * (float)(v3131_r & 255u);
                            float w1 = f0 * (float)((v3131_r >> 8u) & 255u);
                            float w2 = f0 * (float)((v3131_r >> 16u) & 255u);
                            float3 em = mad(w2, c2, mad(w1, c1, w0 * c0));
                            float3 al = c0 + c1 + c2;
                            float rough_acc = mad((float)((v3122_r.x >> 16u) & 255u), a2 * v3097,
                                              mad((float)((v3122_r.x >> 8u) & 255u), a1 * v3096, (float)(v3122_r.x & 255u) * (a0 * v3095)));
                            float base_s = asfloat(v3003) * asfloat(v3008);
                            v3429 = asuint(saturate(mad(a2, v3097, mad(a1, v3096, a0 * v3095)) * v3099));
                            v3430 = saturate(al.x * v3099);
                            v3431 = saturate(al.y * v3099);
                            v3433 = saturate(al.z * v3099);
                            v3432 = asuint((asfloat(v3003) * (asfloat(v3008) * em.x)) * v3099);
                            v3434 = (asfloat(v3003) * (asfloat(v3008) * em.y)) * v3099;
                            v3436 = (asfloat(v3003) * (asfloat(v3008) * em.z)) * v3099;
                            v3435 = (asfloat(v3008) * (f0 * (asfloat(v3003) * rough_acc))) * v3099;
                        } else {
                            uint v3386_r = v3036.Load(v3119);
                            uint v3389_r = v3036.Load(v3116);
                            float v3394 = v3095 * v3099, v3397 = v3096 * v3099, v3400 = v3097 * v3099;
                            float v3412 = asfloat(0x3b808081u) * (float)(v3389_r & 255u);
                            v3429 = asuint(v3099);
                            v3430 = v3394;
                            v3431 = v3397;
                            v3433 = v3400;
                            v3432 = asuint(v3412 * v3394);
                            v3434 = v3412 * v3397;
                            v3436 = v3412 * v3400;
                            v3435 = (asfloat(0x3b808081u) * v3099) * (float)(v3386_r & 255u);
                        }
                        float v3438 = 1.0f - asfloat(v3429);
                        uint v3445 = (v3038_r.x << 16u) >> 24u;
                        uint v3476 = (v3445 > 1u) ? asuint(v3438 * asfloat(v3002)) : v3002;
                        uint v3477 = (v3445 > 1u) ? asuint(v3438 * asfloat(v3004)) : v3004;
                        uint v3493 = (v3445 > 2u) ? asuint(v3438 * asfloat(v2998)) : v2998;
                        float v3501 = ((1.0f - asfloat(v3476)) - asfloat(v3477)) * asfloat(v2994);
                        float v3492 = v3438 * asfloat(v3008);
                        bool v3516 = (v3445 == 0u);
                        v3602 = asuint(v3434 + asfloat(v2986));
                        v3603 = asuint(asfloat(v3432) + asfloat(v2987));
                        v3604 = asuint(v3435 + asfloat(v2988));
                        v3605 = asuint(v3436 + asfloat(v2989));
                        v3534 = v3429;
                        v3536 = asuint(v3501);
                        v3615 = v3493;
                        v3616 = v3476;
                        v3617 = v3516 ? asuint(v3501) : asuint(v3501 * v3438);
                        v3618 = v3477;
                        v3619 = asuint(mad(asfloat(v3429) * v3433, v3501, asfloat(v3005)));
                        v3620 = asuint(mad(asfloat(v3429) * v3430, v3501, asfloat(v3006)));
                        v3621 = asuint(mad(asfloat(v3429) * v3431, v3501, asfloat(v3007)));
                        v3622 = v3516 ? asuint(v3492 * v3438) : asuint(v3492);
                    }
                    uint v3551_r = v3036.Load(min((v3026 + 40u) + v3033, 0x7fffffc0u));
                    if (0u != v3551_r) {
                        float4 v3560_s = open_tex2d_nu(v3551_r).Sample(v470, uv30);
                        float v3575 = (v3088 ? asfloat(v3534) : v3560_s.w) * asfloat(v3536);
                        v3608 = mad(v3575, v3560_s.x, v2992);
                        v3606 = mad(v3575, v3560_s.y, v2990);
                        v3607 = mad(v3575, v3560_s.z - v2991, v2991);
                    }
                }
            }
        }
    }
    // --- Layer 2 / Layer 1 / Layer 0 PBR Blending ---
    float v3670 = rsqrt(mad(inp.tc3.z, inp.tc3.z, mad(inp.tc3.x, inp.tc3.x, inp.tc3.y * inp.tc3.y)));
    bool v3672 = (0.0f < asfloat(v3616)) ? !v1484 : true;
    uint v3673 = v1512 + 56u;
    Texture2DArray<float4> v3677 = open_tex2darr(asuint(v91));
    uint v3679 = (v1509 << 1u) + v1509;
    float v3682 = asfloat(t_tables.Load(tabA_w + 168u));
    uint v3683 = 2u + v3679;
    float v3804 = v3606, v3805 = v3608, v3807 = 0.0f, v3813 = 0.0f;
    uint v3810 = v3619, v3811 = v3620, v3812 = v3621;
    if (!v3672) {
        float v3691 = asfloat(0x3b808081u) * asfloat(v3616);
        float v3693 = asfloat(0xbd20a0a1u) * asfloat(v3616);
        uint v3697_r = v1525.Load(raw_off(v1520, v3673));
        float v3702 = (v2181 == 0.0f) ? 0.0f : (asfloat(v3616) * v2181);
        uint v3703 = v3683 * 76u;
        uint v3711 = raw_shift_base(asuint(v3682));
        ByteAddressBuffer v3716 = open_table_bab(asuint(v3682));
        uint3 v3718_v = v3716.Load3(raw_off(v3711, v3703 + 16u));
        float v3738 = (float)(v3697_r >> 24u);
        float v3740 = (float)(v3718_v.y & 255u);
        float v3743 = (float)((v3718_v.y >> 8u) & 255u);
        float v3745 = (float)(v3718_v.x & 255u);
        float v3748 = (float)((v3718_v.x >> 8u) & 255u);
        float v3752 = (float)((v3718_v.x >> 16u) & 255u);
        float v3760 = (float)(v3718_v.z & 255u);
        float v3763 = (float)((v3718_v.z >> 8u) & 255u);
        float v3766 = (float)((v3718_v.z >> 16u) & 255u);
        float v3769 = (float)(v3718_v.z >> 24u);
        float4 v3773_s = v3677.SampleLevel(v470, float3(saturate(v419), 0.00390625f * (0.5f + v3740), v3743), 0.0f);
        float v3779 = mad(v3763 - v3760, v428, v3760);
        float v3781 = mad(v3769 - v3766, v429, v3766);
        v3805 = mad(v3691, v3779, v3608);
        v3804 = mad(v3691, v3781, v3606);
        v3807 = (v3738 == 0.0f) ? 0.0f : (v3693 * v3738);
        float v3790 = mad(mad(asfloat(0xbb808081u), v3745, v3773_s.x), v2181, asfloat(0x3b808081u) * v3745);
        float v3791 = mad(mad(asfloat(0xbb808081u), v3748, v3773_s.y), v2181, asfloat(0x3b808081u) * v3748);
        float v3792 = mad(mad(asfloat(0xbb808081u), v3752, v3773_s.z), v2181, asfloat(0x3b808081u) * v3752);
        v3811 = asuint(mad(v3790, asfloat(v3616), asfloat(v3620)));
        v3812 = asuint(mad(v3791, asfloat(v3616), asfloat(v3621)));
        v3810 = asuint(mad(v3792, asfloat(v3616), asfloat(v3619)));
        v3813 = v3702;
    }
    bool v3817 = (0.0f < asfloat(v3618)) ? !v2192 : true;
    uint v3819 = 1u + v3679;
    float v3917 = v3804, v3918 = v3805, v3920 = v3807;
    uint v3921 = v3810, v3922 = v3811, v3923 = v3812;
    if (!v3817) {
        uint v3824_r = v1525.Load(raw_off(v1520, v3673));
        uint v3832_r = v1525.Load(raw_off(v1520, v1512 + 76u));
        float v3836 = asfloat(0x3b808081u) * asfloat(v3618);
        float v3838 = asfloat(0xbd20a0a1u) * asfloat(v3618);
        uint v3839 = v3819 * 76u;
        uint v3847 = raw_shift_base(asuint(v3682));
        ByteAddressBuffer v3852 = open_table_bab(asuint(v3682));
        uint2 v3854_v = v3852.Load2(raw_off(v3847, v3839 + 20u));
        float v3866 = (float)(v3824_r >> 24u);
        float v3869 = (float)((v3832_r >> 8u) & 255u);
        float v3871 = (float)(v3832_r & 255u);
        float v3877 = (float)(v3854_v.x & 255u);
        float v3880 = (float)((v3854_v.x >> 8u) & 255u);
        float v3885 = (float)(v3854_v.y & 255u);
        float v3892 = (float)((v3854_v.y >> 8u) & 255u);
        float v3895 = (float)((v3854_v.y >> 16u) & 255u);
        float v3882 = (float)(v3854_v.y >> 24u);
        float v3889 = saturate(mad(asfloat(0xbb808081u), v3871, asfloat(v2406)) * (asfloat(0x437effffu) * (1.0f / v3869)));
        float4 v3896_s = v3677.SampleLevel(v470, float3(v3889, 0.00390625f * (0.5f + v3877), v3880), 0.0f);
        v3918 = mad(v3836, mad(v3892 - v3885, v428, v3885), v3805);
        v3917 = mad(v3836, mad(v3882 - v3895, v429, v3895), v3804);
        v3920 = mad(v3838, v3866, v3807);
        v3921 = asuint(mad(v3896_s.z, asfloat(v3618), asfloat(v3810)));
        v3922 = asuint(mad(v3896_s.x, asfloat(v3618), asfloat(v3811)));
        v3923 = asuint(mad(v3896_s.y, asfloat(v3618), asfloat(v3812)));
    }
    bool v3964 = 0.0f < asfloat(v3617);
    uint v3968 = (v1467 + 172u) + v1477;
    uint v5536 = v3602, v5537 = v3603, v5538 = v3604, v5539 = v3605;
    float v5540 = v3917, v5541 = v3918;
    uint v5542 = 0u, v5543 = 0u, v5544 = 0u, v5545 = 0u, v5546 = 0u, v5547 = 0u, v5548 = 0u, v5549 = 0u, v5550 = 0u;
    float v5551 = v3920, v5552 = 0.0f;
    uint v5553 = 0u, v5554 = 0u, v5555 = 0u;
    float v5556 = 0.0f;
    uint v5557 = 0x3f800000u, v5558 = 0x3f800000u, v5559 = 0x3f800000u;
    uint v5560 = cbv_load(cb128_b, cb128_off, 8u);
    uint v5561 = 0u;
    uint v5562 = v3921, v5563 = v3922, v5564 = v3923, v5565 = 0u;
    float v5566 = 0.0f, v5567 = 0.0f, v5568 = v3813;
    uint v5569 = 0u;
    if (v3964) {
        uint v3973_r = v1525.Load(raw_off(v1520, v1614));
        float v4009 = v421;
        if (((v3973_r >> 27u) & 1u) == 1u) {
            uint3 v3984_r = v1472.Load3(min((v1467 + 64u) + v1477, 0x7fffffc0u));
            uint2 v3991_r = v1472.Load2(min((v1467 + 56u) + v1477, 0x7fffffc0u));
            float v4000 = mad(asfloat(v3984_r.z), inp.tc10.z, mad(asfloat(v3984_r.x), inp.tc10.x, asfloat(v3984_r.y) * inp.tc10.y));
            v4009 = mad(asfloat(v3991_r.x), v4000, asfloat(v3991_r.y));
        }
        float v4010 = saturate(v4009);
        uint v4011 = v3679 * 76u;
        uint v4019 = raw_shift_base(asuint(v3682));
        ByteAddressBuffer v4024 = open_table_bab(asuint(v3682));
        uint2 v4026_v = v4024.Load2(raw_off(v4019, v4011 + 16u));
        float v4037 = -0.5f + v4010;
        float v4039 = (float)(v4026_v.y & 255u);
        float v4042 = (float)((v4026_v.y >> 8u) & 255u);
        float4 v4048_s = v3677.SampleLevel(v470, float3(v4010, 0.00390625f * (0.5f + v4039), v4042), 0.0f);
        float v4057 = asfloat(v1472.Load(min((v1467 + 100u) + v1477, 0x7fffffc0u)));
        float v4076 = asfloat(v1472.Load(min((v1467 + 128u) + v1477, 0x7fffffc0u)));
        float v4071 = asfloat(0x3b808081u) * (float)(v4026_v.x & 255u);
        float v4060 = asfloat(0x3b808081u) * (float)((v4026_v.x >> 8u) & 255u);
        float v4079 = asfloat(0x3b808081u) * (float)((v4026_v.x >> 16u) & 255u);
        float v4066 = asfloat(v3617) * (1.0f - asfloat(v3615));
        float v4078 = log2(v4066);
        bool v4093 = ((v3973_r >> 28u) & 1u) == 1u;
        float v4085 = saturate(v4010 * -2.0f + 1.0f);
        float v4097 = saturate(v4037 + v4037);
        float v4102 = saturate(mad(abs(v4037), -2.0f, 1.0f));
        float v4098 = exp2(lmul(v4057, v4078));
        float v4103 = ((0.0f != v4079) || (0.0f != v4071) || (0.0f != v4060)) ? 0.0f : 1.0f;
        float v4104 = mad(v4103, asfloat(v3617), v3813);
        uint v4117 = 0u;
        if (v4076 < v4098) {
            uint v4111_r = v1472.Load(min((v1467 + 156u) + v1477, 0x7fffffc0u));
            v4117 = (v4111_r == 0u) ? asuint(v4098) : 0x3f800000u;
        }
        uint v4123_r = v4024.Load(raw_off(v4019, v4011 + 72u));
        float v4137 = (asfloat(0x3b808081u) * asfloat(v4117)) * (float)(v4123_r >> 24u);
        bool v4138 = ((v3973_r >> 8u) & 1u) == 1u;
        float v4141 = v4138 ? mad(v4137, v4071, asfloat(v3603)) : asfloat(v3603);
        float v4144 = v4138 ? mad(v4137, v4060, asfloat(v3602)) : asfloat(v3602);
        float v4147 = v4138 ? mad(v4137, v4079, asfloat(v3605)) : asfloat(v3605);
        bool v4150 = ((v3973_r >> 30u) & 1u) == 1u;
        float v4152 = v4150 ? mad(v4137, v419, v4141) : v4141;
        float v4155 = v4150 ? mad(v4137, v421, v4144) : v4144;
        float v4158 = v4150 ? mad(v4137, v423, v4147) : v4147;
        uint v4245 = asuint(v4155), v4246 = asuint(v4152), v4247 = asuint(v4158);
        uint v4250 = asuint(v4060), v4251 = asuint(v4071), v4252 = asuint(v4079);
        if ((0x30000000u & v3973_r) != 0u) {
            uint v4169_r = v4024.Load(raw_off(v4019, v4011 + 4u));
            uint v4178_r = v4024.Load(raw_off(v4019, v3819 * 76u + 4u));
            uint v4187_r = v4024.Load(raw_off(v4019, v3683 * 76u + 4u));
            float3 c0 = float3((float)(v4169_r & 255u), (float)((v4169_r >> 8u) & 255u), (float)((v4169_r >> 16u) & 255u));
            float3 c1 = float3((float)(v4178_r & 255u), (float)((v4178_r >> 8u) & 255u), (float)((v4178_r >> 16u) & 255u));
            float3 c2 = float3((float)(v4187_r & 255u), (float)((v4187_r >> 8u) & 255u), (float)((v4187_r >> 16u) & 255u));
            float3 cm = asfloat(0x3b808081u) * mad(c2, v4097, mad(c1, v4102, c0 * v4085));
            v4251 = v4093 ? asuint(cm.x) : asuint(v4071);
            v4250 = v4093 ? asuint(cm.y) : asuint(v4060);
            v4252 = v4093 ? asuint(cm.z) : asuint(v4079);
            bool v4234 = ((v3973_r >> 29u) & 1u) == 1u;
            v4246 = asuint(v4234 ? mad(cm.x, v4137, v4152) : v4152);
            v4245 = asuint(v4234 ? mad(cm.y, v4137, v4155) : v4155);
            v4247 = asuint(v4234 ? mad(cm.z, v4137, v4158) : v4158);
        }
        float v4260 = mad(v4048_s.x - asfloat(v4251), v4103, asfloat(v4251));
        float v4261 = mad(v4048_s.y - asfloat(v4250), v4103, asfloat(v4250));
        float v4262 = mad(v4048_s.z - asfloat(v4252), v4103, asfloat(v4252));
        float cb128_13x = asfloat(cbv_load(cb128_b, cb128_off, 208u));
        float v4267 = mad(cb128_13x, v419 - v4260, v4260);
        float v4268 = mad(cb128_13x, v421 - v4261, v4261);
        float v4269 = mad(cb128_13x, v423 - v4262, v4262);
        uint v4270 = 16u & v3973_r;
        float v4495 = 0.0f;
        uint v4496 = 0u, v4497 = 0u, v4498 = 0u;
        if (0u == v4270) {
            float v4279 = asfloat(v1472.Load(min((v1467 + 104u) + v1477, 0x7fffffc0u)));
            float v4283 = asfloat(v1472.Load(min((v1467 + 132u) + v1477, 0x7fffffc0u)));
            float v4288 = exp2(lmul(v4279, v4078));
            uint v4302 = 0u;
            if (v4283 < v4288) {
                uint v4296_r = v1472.Load(min((v1467 + 160u) + v1477, 0x7fffffc0u));
                v4302 = (v4296_r == 0u) ? asuint(v4288) : 0x3f800000u;
            }
            bool v4304 = (1024u & v3973_r) == 0u;
            float3 s0 = float3(0.0f, 0.0f, 0.0f);
            float a0 = 0.0f;
            if (!v4304) {
                uint w32 = v4024.Load(raw_off(v4019, v4011 + 32u));
                float3 t = asfloat(0x3b808081u) * float3((float)(w32 & 255u), (float)((w32 >> 8u) & 255u), (float)((w32 >> 16u) & 255u));
                bool nz = (t.x != 0.0f) || (t.y != 0.0f) || (t.z != 0.0f);
                s0 = nz ? t : float3(0.0f, 0.0f, 0.0f);
                a0 = nz ? 1.0f : 0.0f;
            }
            float3 s_out = s0;
            float a_out = a0;
            if (v4093) {
                uint w1 = v4024.Load(raw_off(v4019, v3819 * 76u + 32u));
                uint w2 = v4024.Load(raw_off(v4019, v3683 * 76u + 32u));
                float3 t1 = asfloat(0x3b808081u) * float3((float)(w1 & 255u), (float)((w1 >> 8u) & 255u), (float)((w1 >> 16u) & 255u));
                float3 t2 = asfloat(0x3b808081u) * float3((float)(w2 & 255u), (float)((w2 >> 8u) & 255u), (float)((w2 >> 16u) & 255u));
                bool nz1 = (t1.x != 0.0f) || (t1.y != 0.0f) || (t1.z != 0.0f);
                bool nz2 = (t2.x != 0.0f) || (t2.y != 0.0f) || (t2.z != 0.0f);
                s_out = mad(nz2 ? t2 : float3(0.0f, 0.0f, 0.0f), v4097, mad(nz1 ? t1 : float3(0.0f, 0.0f, 0.0f), v4102, s0 * v4085));
                a_out = mad(nz2 ? 1.0f : 0.0f, v4097, mad(nz1 ? 1.0f : 0.0f, v4102, a0 * v4085));
            }
            v4498 = asuint((s_out.x == 0.0f) ? 0.0f : (s_out.x * asfloat(v4302)));
            v4497 = asuint(s_out.y * asfloat(v4302));
            v4496 = asuint(s_out.z * asfloat(v4302));
            v4495 = (a_out == 0.0f) ? 0.0f : (a_out * asfloat(v4302));
        }
        uint v4505_r = v4024.Load(raw_off(v4019, v4011 + 64u));
        float3 g0 = float3((float)(v4505_r & 255u), (float)((v4505_r >> 8u) & 255u), (float)((v4505_r >> 16u) & 255u));
        float ga0 = (float)(v4505_r >> 24u);
        float3 g_out = g0;
        float ga_out = ga0;
        if (v4093) {
            uint w1 = v4024.Load(raw_off(v4019, v3819 * 76u + 64u));
            uint w2 = v4024.Load(raw_off(v4019, v3683 * 76u + 64u));
            float3 g1 = float3((float)(w1 & 255u), (float)((w1 >> 8u) & 255u), (float)((w1 >> 16u) & 255u));
            float3 g2 = float3((float)(w2 & 255u), (float)((w2 >> 8u) & 255u), (float)((w2 >> 16u) & 255u));
            g_out  = mad(g2, v4097, mad(g1, v4102, g0 * v4085));
            ga_out = mad((float)(w2 >> 24u), v4097, mad((float)(w1 >> 24u), v4102, ga0 * v4085));
        }
        uint4 v4571_r = v1472.Load4(min((v1467 + 108u) + v1477, 0x7fffffc0u));
        uint4 v4581_r = v1472.Load4(min((v1467 + 136u) + v1477, 0x7fffffc0u));
        float v4568 = asfloat(0x3b808081u) * g_out.x;
        float v4586 = asfloat(0x3b808081u) * g_out.y;
        float v4577 = asfloat(0x3b808081u) * g_out.z;
        float v4591 = exp2(lmul(asfloat(v4571_r.x), v4078));
        uint v4605 = 0u;
        if (asfloat(v4581_r.x) < v4591) {
            uint v4599_r = v1472.Load(min((v1467 + 164u) + v1477, 0x7fffffc0u));
            v4605 = (v4599_r == 0u) ? asuint(v4591) : 0x3f800000u;
        }
        float v4641 = asfloat(0x3b808081u) * ga_out;
        float v4647 = (v4641 == 0.0f) ? 0.0f : (v4641 * asfloat(v4605));
        float v4642 = exp2(lmul(asfloat(v4571_r.y), v4078));
        uint v4661 = 0u;
        if (asfloat(v4581_r.y) < v4642) {
            uint v4655_r = v1472.Load(min((v1467 + 168u) + v1477, 0x7fffffc0u));
            v4661 = (v4655_r == 0u) ? asuint(v4642) : 0x3f800000u;
        }
        uint v4667_r = v4024.Load(raw_off(v4019, v4011 + 68u));
        float v4672 = (float)((v4667_r >> 16u) & 255u);
        float v4703 = v4672;
        if (v4093) {
            uint w1 = v4024.Load(raw_off(v4019, v3819 * 76u + 68u));
            uint w2 = v4024.Load(raw_off(v4019, v3683 * 76u + 68u));
            v4703 = mad((float)((w2 >> 16u) & 255u), v4097, mad((float)((w1 >> 16u) & 255u), v4102, v4672 * v4085));
        }
        float v4707 = mad(asfloat(0x3b808081u) * v4703, asfloat(v4661), asfloat(v3604));
        uint v4714_r = v4024.Load(raw_off(v4019, v4011 + 24u));
        uint v4722_r = v4024.Load(raw_off(v4019, v4011 + 60u));
        bool v4733 = (0x01000000u & v4722_r) == 0u;
        float v4735 = (float)(v4714_r & 255u);
        float v4738 = (float)((v4714_r >> 8u) & 255u);
        float v4732 = asfloat(0x3b808081u) * (float)((v4714_r >> 16u) & 255u);
        float v4730 = asfloat(0x3b808081u) * (float)(v4714_r >> 24u);
        float v4868;
        float v4871_f;
        if (v4093) {
            float m0 = asfloat(0x3b808081u) * (float)((v4722_r >> 16u) & 255u);
            float r0_lo = v4733 ? v4732 : m0;
            float r0_hi = v4733 ? v4730 : m0;
            uint w1_24 = v4024.Load(raw_off(v4019, v3819 * 76u + 24u));
            uint w1_60 = v4024.Load(raw_off(v4019, v3819 * 76u + 60u));
            bool ov1 = ((w1_60 >> 24u) & 1u) == 1u;
            float m1 = asfloat(0x3b808081u) * (float)((w1_60 >> 16u) & 255u);
            float r1_lo = ov1 ? m1 : (asfloat(0x3b808081u) * (float)((w1_24 >> 16u) & 255u));
            float r1_hi = ov1 ? m1 : (asfloat(0x3b808081u) * (float)(w1_24 >> 24u));
            uint w2_24 = v4024.Load(raw_off(v4019, v3683 * 76u + 24u));
            uint w2_60 = v4024.Load(raw_off(v4019, v3683 * 76u + 60u));
            bool ov2 = ((w2_60 >> 24u) & 1u) == 1u;
            float m2 = asfloat(0x3b808081u) * (float)((w2_60 >> 16u) & 255u);
            float r2_lo = ov2 ? m2 : (asfloat(0x3b808081u) * (float)((w2_24 >> 16u) & 255u));
            float r2_hi = ov2 ? m2 : (asfloat(0x3b808081u) * (float)(w2_24 >> 24u));
            float r_lo = mad(r2_lo, v4097, mad(r1_lo, v4102, r0_lo * v4085));
            float r_hi = mad(r2_hi, v4097, mad(r1_hi, v4102, r0_hi * v4085));
            float p_lo = mad((float)(w2_24 & 255u), v4097, (float)(w1_24 & 255u) * v4102 + v4735 * v4085);
            float p_hi = mad((float)((w2_24 >> 8u) & 255u), v4097, (float)((w1_24 >> 8u) & 255u) * v4102 + v4738 * v4085);
            v4868 = mad(r_hi - r_lo, v429, r_lo);
            v4871_f = mad(asfloat(0x3b808081u) * (p_hi - p_lo), v428, asfloat(0x3b808081u) * p_lo);
        } else {
            float m0 = asfloat(0x3b808081u) * (float)((v4722_r >> 16u) & 255u);
            float r_lo = v4733 ? v4732 : m0;
            float r_hi = v4733 ? v4730 : m0;
            v4868 = mad(r_hi - r_lo, v429, r_lo);
            v4871_f = asfloat(0x3b808081u) * mad(v4738 - v4735, v428, v4735);
        }
        float v4874 = asfloat(v3617) * v4871_f + v3918;
        float v4875 = mad(v4868, asfloat(v3617), v3917);
        float v4881 = asfloat(0x3b808081u) * (float)(v4722_r & 255u);
        float v4883 = asfloat(0x3b808081u) * (float)((v4722_r >> 8u) & 255u);
        float v4927_f = v4881, v4926_f = v4883;
        if (v4093) {
            uint w2_60 = v4024.Load(raw_off(v4019, v3683 * 76u + 60u));
            uint w1_60 = v4024.Load(raw_off(v4019, v3819 * 76u + 60u));
            v4927_f = mad(asfloat(0x3b808081u), mad((float)(w2_60 & 255u), v4097, (float)(w1_60 & 255u) * v4102), v4881 * v4085);
            v4926_f = mad(asfloat(0x3b808081u), mad((float)((w2_60 >> 8u) & 255u), v4097, (float)((w1_60 >> 8u) & 255u) * v4102), v4883 * v4085);
        }
        uint v4933_r = v4024.Load(raw_off(v4019, v4011 + 12u));
        uint v4942_r = v4024.Load(raw_off(v4019, v3683 * 76u + 12u));
        uint v4951_r = v4024.Load(raw_off(v4019, v3819 * 76u + 12u));
        float v4955 = mad(v4927_f, asfloat(v3617), v3920);
        float v5006 = (v4926_f == 0.0f) ? 0.0f : (v4926_f * asfloat(v3617));
        uint v5007 = ubfe_u32(1u, 27u, v4722_r);
        float v5060 = exp2(lmul(asfloat(v4571_r.z), v4078));
        float v5012 = f16tof32(f32tof16(inp.tc3.y * inp.tc3.y));
        float v5062 = f16tof32(f32tof16(mad(inp.tc3.x, inp.tc3.x, v5012)));
        float v5110 = f16tof32(f32tof16(mad(inp.tc3.z, inp.tc3.z, v5062)));
        float v5158 = f16tof32(f32tof16(rsqrt(v5110)));
        float v5301 = f16tof32(f32tof16(mad(v5158, inp.tc3.y, 0.0f)));
        float v5304 = f16tof32(f32tof16(mad(v5158, inp.tc3.x, 0.0f)));
        float v5307 = f16tof32(f32tof16(mad(v5158, inp.tc3.z, 0.0f)));
        float v5317 = max(asfloat(0x38d1b717u), abs(mad(inp.tc4.z, v5307, mad(inp.tc4.x, v5304, mad(inp.tc4.y, v5301, 0.0f)))));
        float v5319 = f16tof32(v4942_r);
        float v5330 = max(0.0f, f16tof32(v4951_r >> 16u));
        float v5331 = (0.0f < v5319) ? (1.0f / v5317) : v5317;
        float v5343 = min(f16tof32(v4942_r >> 16u), v5331 * v5330);
        float v5352 = asfloat(0xbfb8aa3bu) * max(0.0f, mad(abs(v5319), v5343 - v5330, v5330));
        float v5365 = mad(exp2(mad(v5352, f16tof32(v4933_r), 0.0f)) - 1.0f, asfloat(v3617), 1.0f);
        float v5368 = mad(exp2(mad(v5352, f16tof32(v4933_r >> 16u), 0.0f)) - 1.0f, asfloat(v3617), 1.0f);
        float v5370 = mad(exp2(mad(v5352, f16tof32(v4951_r), 0.0f)) - 1.0f, asfloat(v3617), 1.0f);
        uint v5382 = 0u;
        if (asfloat(v4581_r.z) < v5060) {
            uint v5376_r = v1472.Load(min(v3968, 0x7fffffc0u));
            v5382 = (v5376_r == 0u) ? asuint(v5060) : 0x3f800000u;
        }
        float v5391 = (asfloat(0x3b808081u) * asfloat(v5382)) * (float)(v4123_r & 255u);
        uint v5460 = 0u, v5461 = 0u, v5462 = 0u;
        uint v5463 = v5560;
        uint v5464 = 0u;
        float v5465 = v4268, v5466 = v4267, v5467 = v4269;
        if (asfloat(0x3c23d70au) < v5391) {
            uint v5400_r = v4024.Load(raw_off(v4019, v4011 + 32u));
            float v5412 = asfloat(0x3b808081u) * (float)((v4123_r >> 8u) & 255u);
            float v5441 = mad(asfloat(0x3c008081u), (float)((v4123_r >> 16u) & 255u), -1.0f);
            float v5443 = (0u != v4270) ? 1.0f : 0.0f;
            float s0 = sqrt(v4267), s1 = sqrt(v4268), s2 = sqrt(v4269);
            float v5444 = mad(v5443, mad(asfloat(0x3b808081u), (float)(v5400_r & 255u), -s0), s0);
            float v5445 = mad(v5443, mad(asfloat(0x3b808081u), (float)((v5400_r >> 8u) & 255u), -s1), s1);
            float v5446 = mad(v5443, mad(asfloat(0x3b808081u), (float)((v5400_r >> 16u) & 255u), -s2), s2);
            v5462 = asuint((v5444 == 0.0f) ? 0.0f : (v5444 * v5391));
            v5461 = asuint((v5445 == 0.0f) ? 0.0f : (v5445 * v5391));
            v5460 = asuint((v5446 == 0.0f) ? 0.0f : (v5446 * v5391));
            v5463 = asuint(v5441);
            v5464 = 8u;
            v5466 = v5412 * v4267;
            v5465 = v5412 * v4268;
            v5467 = v5412 * v4269;
        }
        float v5474 = exp2(lmul(asfloat(v4571_r.w), log2(asfloat(v3617))));
        uint v5488 = 0u;
        if (asfloat(v4581_r.w) < v5474) {
            uint v5482_r = v1472.Load(min((v1467 + 176u) + v1477, 0x7fffffc0u));
            v5488 = (v5482_r == 0u) ? asuint(v5474) : 0x3f800000u;
        }
        float v5499 = mad(asfloat(0x3c40c0c2u), (float)(v4667_r & 255u), -1.0f);
        uint v5495 = v4667_r >> 24u;
        float v5505 = (asfloat(0x3c40c0c2u) * asfloat(v5488)) * (float)((v4667_r >> 8u) & 255u);
        float v5507 = mad(v5499, asfloat(v5488), 1.0f);
        uint v5508 = (0u != v5495) ? asuint(v4066) : 0u;
        uint v5516 = asuint(v4647);
        uint v5517 = 0u;
        if (((v3973_r >> 13u) & 1u) == 1u) {
            v5516 = asuint(mad(asfloat(0x3b808081u) * asfloat(v3617), ga0, v4647));
            v5517 = v363;
        }
        float v5522 = asfloat(v3622) * asfloat(v3617);
        v5536 = v4245; v5537 = v4246; v5538 = asuint(v4707); v5539 = v4247;
        v5540 = v4875; v5541 = v4874;
        v5542 = v5508; v5543 = v5516; v5544 = v5460; v5545 = v5007; v5546 = v5461;
        v5547 = asuint(0.5f * (-1.0f + v5507)); v5548 = v5462; v5549 = asuint(v5505); v5550 = v5495;
        v5551 = v4955; v5552 = v4495; v5553 = v4496; v5554 = v4497; v5555 = v4498; v5556 = v5006;
        v5557 = asuint(v5370); v5558 = asuint(v5368); v5559 = asuint(v5365);
        v5560 = v5463; v5561 = v5464;
        v5562 = asuint(mad(v5522, v5467, asfloat(v3921)));
        v5563 = asuint(mad(v5522, v5466, asfloat(v3922)));
        v5564 = asuint(mad(v5522, v5465, asfloat(v3923)));
        v5565 = asuint(v4577); v5566 = v4568; v5567 = v4586; v5568 = v4104; v5569 = v5517;
    }

    // --- Detail / Micro-Wear Modulation ---
    float v5772 = 0.0f, v5773 = 0.0f, v5774 = 0.0f, v5775 = 0.0f;
    if ((cb129_w0 & 64u) == 0u) {
        uint v5579_r  = v1525.Load(raw_off(v1520, v1512 + 60u));
        uint2 v5586_v = v1525.Load2(raw_off(v1520, v1512));
        uint v5591_r  = v1525.Load(raw_off(v1520, v1614));
        uint v5607_r  = v1525.Load(raw_off(v1520, v1512 + 92u));
        uint2 v5613_r = v1472.Load2(min((v1467 + 76u) + v1477, 0x7fffffc0u));
        float v5653 = v1481 * (asfloat(0x3e48c8cau) * (float)(v5607_r >> 24u));
        float4 v5671_s = open_tex2d(asuint(v274)).Sample(v412, float2(mad(v5653, inp.tc0.z, asfloat(v5613_r.x)), mad(v5653, inp.tc0.w, asfloat(v5613_r.y))));
        uint2 v5678_r = v1472.Load2(min((v1467 + 44u) + v1477, 0x7fffffc0u));
        float v5679 = asfloat(v5678_r.x), v5680 = asfloat(v5678_r.y);
        float v5697 = saturate(v5680 * mad(-v5679, 1.0f - v5671_s.z, 1.0f));
        float v5699 = saturate(v5680 * mad(-v5679, 1.0f - v5671_s.x, 1.0f));
        float v5701 = saturate(v5680 * mad(-v5679, 1.0f - v5671_s.y, 1.0f));
        float v5687 = asfloat(0x3b808081u) * mad((float)(v5586_v.x & 255u), inp.col0.w, (float)((v5586_v.x >> 8u) & 255u));
        float v5681 = asfloat(0x3b808081u) * mad((float)(v5586_v.y & 255u), inp.col0.w, (float)((v5586_v.y >> 8u) & 255u));
        float v5710 = saturate(v5681 * v5701);
        float v5714 = v5687 * v5701;
        float v5716 = (asfloat(0x3b808081u) * v5699) * (float)((v5607_r >> 8u) & 255u);
        float v5715 = (asfloat(0x3b808081u) * v5697) * (float)((v5607_r >> 16u) & 255u);
        float v5744 = saturate(((((v5591_r >> 21u) & 1u) != 0u) ? v5715 : 0.0f) + ((((v5591_r >> 18u) & 1u) != 0u) ? v5716 : 0.0f) + ((((v5591_r >> 24u) & 1u) != 0u) ? v5710 : 0.0f));
        float v5741 = saturate(((((v5591_r >> 22u) & 1u) != 0u) ? v5715 : 0.0f) + ((((v5591_r >> 19u) & 1u) != 0u) ? v5716 : 0.0f) + ((((v5591_r >> 25u) & 1u) != 0u) ? v5710 : 0.0f));
        float v5759 = saturate(((((v5591_r >> 23u) & 1u) != 0u) ? v5715 : 0.0f) + ((((v5591_r >> 20u) & 1u) != 0u) ? v5716 : 0.0f) + ((((v5591_r >> 26u) & 1u) != 0u) ? v5710 : 0.0f));
        float v5726 = mad(asfloat(0x3c008081u), (float)((v5579_r >> 8u) & 255u), -1.0f);
        float v5737 = mad(asfloat(0x3c008081u), (float)(v5579_r >> 24u), -1.0f);
        v5772 = clamp(mad(v5737, v5715, mad(v5726, v5716, v5714)), -1.0f, 1.0f);
        v5773 = (asfloat(0x3d20a0a1u) * v5741) * (float)((v5579_r >> 16u) & 255u);
        v5774 = v5759;
        v5775 = (asfloat(0x3d20a0a1u) * v5744) * (float)(v5579_r & 255u);
    }

    // --- HSV Color Adjust ---
    float v5784 = max(asfloat(v5564), asfloat(v5562));
    float v5788 = min(asfloat(v5564), asfloat(v5562));
    bool v5790 = asfloat(v5564) < asfloat(v5562);
    uint v5794_r = v1525.Load(raw_off(v1520, v3673));
    float v5803 = min(asfloat(v5563), v5784);
    float v5808 = max(asfloat(v5563), v5784);
    float v5816 = min(v5803, v5788);
    float v5821 = v5808 - v5816;
    float v5822 = v5803 - v5788;
    uint v5824 = (asfloat(v5563) < v5784) ? (v5790 ? 0x3f2aaaabu : 0xbeaaaaabu) : (v5790 ? 0xbf800000u : 0u);
    float v5834 = mad(v5822, 1.0f / mad(6.0f, v5821, asfloat(0x2edbe6ffu)), asfloat(v5824));
    float v5818 = asfloat(0x3b808081u) * asfloat(v3617);
    float v5828 = (v5775 == 0.0f) ? 0.0f : (v5818 * v5775);
    float v5831 = (v5773 == 0.0f) ? 0.0f : (v5818 * v5773);
    float v5838 = (float)((v5794_r >> 16u) & 255u);
    float v5841 = (float)((v5794_r >> 8u) & 255u);
    float v5843 = (float)(v5794_r & 255u);
    float v5850 = lmul(v5821, 1.0f / (asfloat(0x2edbe6ffu) + v5808));
    float v5853 = (v5838 == 0.0f) ? 0.0f : (v5838 * asfloat(v3616));
    float v5856 = saturate(mad(-v5828, v5843, v5551));
    float v5862 = (-0.5f + v421) * ((1.0f - v5568) * 2.0f);
    uint v5864 = 0x7fffffffu & asuint(v5834);
    float v5867 = saturate(mad(v5831, v5843, v5556));
    float v5871 = (v5841 == 0.0f) ? 0.0f : (v5841 * asfloat(v3618));
    float v5874 = (v5843 == 0.0f) ? 0.0f : (v5843 * asfloat(v3617));
    float v5878 = saturate(mad(asfloat(0x3b808081u) * mad(v5843, asfloat(v3617), mad(v5841, asfloat(v3618), v5853)), v5774, v5540));
    float v5881 = asfloat(v3618) + asfloat(v3617);
    float v5998, v5999;
    if (0.0f > v5862) {
        uint v5899 = raw_shift_base(asuint(v3682));
        ByteAddressBuffer v5904 = open_table_bab(asuint(v3682));
        uint v5906_r = v5904.Load(raw_off(v5899, v3683 * 76u + 28u));
        uint v5915_r = v5904.Load(raw_off(v5899, v3679 * 76u + 28u));
        float m2 = (float)((v5906_r >> 16u) & 255u);
        float m0 = (float)((v5915_r >> 16u) & 255u);
        float v5930 = mad(asfloat(0xbb808081u) * mad(m0, v5881, (m2 == 0.0f) ? 0.0f : (m2 * asfloat(v3616))), saturate(-v5862), 1.0f);
        v5998 = v5930 * v5808;
        v5999 = mad(-v5930, 1.0f - v5850, 1.0f);
    } else {
        uint v5959 = raw_shift_base(asuint(v3682));
        ByteAddressBuffer v5964 = open_table_bab(asuint(v3682));
        uint v5966_r = v5964.Load(raw_off(v5959, v3683 * 76u + 28u));
        uint v5975_r = v5964.Load(raw_off(v5959, v3679 * 76u + 28u));
        float m2 = (float)(v5966_r >> 24u);
        float m0 = (float)(v5975_r >> 24u);
        float v5988 = mad(asfloat(0xbb808081u) * mad(m0, v5881, (m2 == 0.0f) ? 0.0f : (m2 * asfloat(v3616))), saturate(v5862), 1.0f);
        v5998 = mad(-v5988, 1.0f - v5808, 1.0f);
        v5999 = lmul(v5988, v5850);
    }
    float v6061 = v5998, v6062 = v5999;
    if (0.0f != v5772) {
        uint v6012 = raw_shift_base(asuint(v3682));
        ByteAddressBuffer v6017 = open_table_bab(asuint(v3682));
        uint v6019_r = v6017.Load(raw_off(v6012, v3683 * 76u + 28u));
        uint v6028_r = v6017.Load(raw_off(v6012, v3679 * 76u + 28u));
        float m2 = (float)((v6019_r >> 8u) & 255u);
        float m0 = (float)((v6028_r >> 8u) & 255u);
        float v6039 = (asfloat(0x3b808081u) * v5772) * ((v5853 + v5874) + v5871);
        float v6050 = asfloat(0x3b808081u) * mad(m2, asfloat(v3616), (m0 == 0.0f) ? 0.0f : (m0 * v5881));
        float v6052 = mad(-v6050, v6039, 1.0f);
        v6061 = mad(-v6052, 1.0f - v5998, 1.0f);
        v6062 = lmul(v6052, v5999);
    }
    float v6087 = lmul(mad(saturate(2.0f - abs(mad(6.0f, asfloat(v5864), -2.0f))) - 1.0f, v6062, 1.0f), v6061);
    float v6092 = lmul(mad(saturate(2.0f - abs(mad(6.0f, asfloat(v5864), -4.0f))) - 1.0f, v6062, 1.0f), v6061);
    float v6097 = lmul(mad(saturate(abs(mad(asfloat(v5864), 6.0f, -3.0f)) - 1.0f) - 1.0f, v6062, 1.0f), v6061);

    // --- Rain / Wetness & Blood / Damage Overlay ---
    float v6786 = v434, v6787 = v406, v6788 = v2176, v6789 = v2177;
    uint v6790 = v2178, v6791 = v2179, v6792 = v2180, v6793 = asuint(v5878);
    float v6794 = v3607, v6795 = v5541;
    uint v6796 = v5544, v6797 = v5546, v6798 = v5548;
    uint v6799 = asuint(v6087), v6800 = asuint(v6097), v6801 = asuint(v6092);
    uint v6802 = asuint(v5856), v6803 = asuint(v5867);
    uint v6804 = v5560, v6805 = v3617, v6806 = v5561;
    if (v696 == 0u) {
        Texture2DArray<float4> v6105 = open_tex2darr(asuint(v140));
        float v6465 = v434, v6466 = v406, v6467 = v2176, v6468 = v2177;
        uint v6469 = v2178, v6470 = v2179, v6471 = v2180, v6472 = asuint(v5878);
        float v6473 = v3607, v6474 = v5541;
        uint v6475 = asuint(v6087), v6476 = asuint(v6097), v6477 = asuint(v6092);
        uint v6478 = asuint(v5856), v6479 = asuint(v5867), v6480 = v3617;
        if (0.0f < (asfloat(v3615) + asfloat(v1353))) {
            float v6113 = asfloat(v1472.Load(min((v1467 + 480u) + v1477, 0x7fffffc0u)));
            uint v6116_r = v1472.Load(min((v1467 + 712u) + v1477, 0x7fffffc0u));
            uint4 v6123_r = v1472.Load4(min((v1467 + 748u) + v1477, 0x7fffffc0u));
            uint4 v6131_r = v1472.Load4(min((v1467 + 592u) + v1477, 0x7fffffc0u));
            uint4 v6142_r = v1472.Load4(min((v1467 + 324u) + v1477, 0x7fffffc0u));
            uint4 v6149_r = v1472.Load4(min((v1467 + 660u) + v1477, 0x7fffffc0u));
            uint2 v6156_r = v1472.Load2(min((v1467 + 692u) + v1477, 0x7fffffc0u));
            float v6162   = asfloat(v1472.Load(min((v1467 + 872u) + v1477, 0x7fffffc0u)));
            uint2 v6167_r = v1472.Load2(min((v1467 + 764u) + v1477, 0x7fffffc0u));
            float v6188   = asfloat(v1472.Load(min((v1467 + 620u) + v1477, 0x7fffffc0u)));
            uint3 v6193_r = v1472.Load3(min((v1467 + 240u) + v1477, 0x7fffffc0u));
            float v6200   = asfloat(v1472.Load(min((v1467 + 40u) + v1477, 0x7fffffc0u)));
            float v6204   = asfloat(v1472.Load(min((v1467 + 200u) + v1477, 0x7fffffc0u)));
            uint2 v6219_r = v1472.Load2(min((v1467 + 556u) + v1477, 0x7fffffc0u));
            float v6179 = max(asfloat(v3615), asfloat(v1353));
            float v6184 = v1481 * v6113;
            float v6208 = v6184 * inp.tc0.z, v6213 = v6184 * inp.tc0.w;
            float v6209 = (float)v6116_r;
            uint cb128_21y = cbv_load(cb128_b, cb128_off, 340u);
            bool v6223 = asfloat(cb128_21y) >= 0.0f;
            float v6229 = open_tex2darr(asuint(v147)).Sample(v249, float3(v6208, v6213, v6209)).z;
            float4 v6233_s = v6105.Sample(v249, float3(v6208, v6213, round(trunc(v6223 ? asfloat(cb128_21y) : v6209))));
            float v6239 = mad(v6233_s.x, 2.0f, -1.0f), v6240 = mad(v6233_s.y, 2.0f, -1.0f);
            float v6242 = saturate((v6179 - v6162) * (1.0f / (1.0f - v6162)));
            float v6243 = v6242 * v6242;
            float v6244 = mad(v6242, -2.0f, 3.0f);
            float v6252 = saturate(mad(-((v6243 == 0.0f) ? 0.0f : (v6200 * v6243)), v6244, v5856));
            float v6255 = saturate(mad((v6243 == 0.0f) ? 0.0f : (v6204 * v6243), v6244, v5867));
            float v6126 = asfloat(v6123_r.y), v6127 = asfloat(v6123_r.z);
            float v6264 = saturate(mad(inp.col1.x, 1.0f, -(v6126 - v6127)) * (1.0f / v6127));
            float v6270 = (v6264 * v6264) * mad(v6264, -2.0f, 3.0f);
            float v6286 = (v6270 == 0.0f) ? 0.0f : (v6270 * max(asfloat(v6123_r.x), v6188 * asfloat(v1353)));
            float v6267 = saturate((v6179 - asfloat(v6156_r.x)) * (1.0f / (asfloat(v6156_r.y) - asfloat(v6156_r.x))));
            float v6289 = (v6267 * v6267) * mad(v6267, -2.0f, 3.0f);
            float v6291 = mad(-asfloat(v6123_r.w), v6286, 1.0f);
            float v6294 = mad(mad(v6291, asfloat(v6193_r.x), -v6097), v6289, v6097);
            float v6300 = mad(mad(v6291, asfloat(v6193_r.y), -v6087), v6289, v6087);
            float v6302 = mad(mad(v6291, asfloat(v6193_r.z), -v6092), v6289, v6092);
            float v6315 = (-0.5f + v6229) * (asfloat(v6131_r.x) + asfloat(v6131_r.x));
            float v6309 = saturate((v6179 - asfloat(v6149_r.x)) * (1.0f / (asfloat(v6149_r.y) - asfloat(v6149_r.x))));
            float v6318 = v6309 * v6309;
            float v6317 = mad(asfloat(v6142_r.w) - asfloat(v6142_r.z), v6315, asfloat(v6142_r.z) - v5541);
            float v6324 = mad((v6318 == 0.0f) ? 0.0f : (v6318 * v6317), mad(v6309, -2.0f, 3.0f), v5541);
            float v6326 = mad(asfloat(v6142_r.y) - asfloat(v6142_r.x), v6315, asfloat(v6142_r.x));
            float v6331 = mad(v6286, mad(asfloat(v6167_r.y) - asfloat(v6167_r.x), v6315, asfloat(v6167_r.x) - v6326), v6326 - v5878);
            float v6336 = saturate((v6179 - asfloat(v6149_r.z)) * (1.0f / (asfloat(v6149_r.w) - asfloat(v6149_r.z))));
            float v6337 = v6336 * v6336;
            float v6342 = mad((v6337 == 0.0f) ? 0.0f : (v6337 * v6331), mad(v6336, -2.0f, 3.0f), v5878);
            float v6345 = asfloat(v1353) - asfloat(v6219_r.x);
            float v6346 = 1.0f / (asfloat(v6219_r.y) - asfloat(v6219_r.x));
            float v6349 = saturate(v6345 * v6346);
            float v6356 = saturate(lmul(-v6345, v6346) + 1.0f);
            float v6360 = mad(-v6349, asfloat(v2180), asfloat(v2180));
            float v6366 = v6356 * v406;
            float v6369 = (v6356 == 0.0f) ? 0.0f : (v6356 * v434);
            float v6374 = v6356 * asfloat(v2178);
            float v6378 = (v6356 == 0.0f) ? 0.0f : (v6356 * asfloat(v2179));
            float v6390 = saturate((v6179 - asfloat(v6131_r.z)) * (1.0f / (asfloat(v6131_r.w) - asfloat(v6131_r.z))));
            float v6396 = mad(mad(asfloat(v6131_r.y) * v6239, v6390, -v2176), v6179, v2176);
            float v6399 = mad(mad(asfloat(v6131_r.y) * v6240, v6390, -v2177), v6179, v2177);
            float v6398 = mad(v6349, 1.0f - v3607, v3607);
            float v6403 = (1.0f - v6179) * asfloat(v3617);
            if (0.0f < asfloat(v1353)) {
                uint3 v6411_r = v1472.Load3(min((v1467 + 720u) + v1477, 0x7fffffc0u));
                uint3 v6424_r = v1472.Load3(min((v1467 + 632u) + v1477, 0x7fffffc0u));
                float v6421 = v1481 * asfloat(v6411_r.z);
                float4 v6439_s = v6105.Sample(v249, float3(v6421 * inp.tc0.z, v6421 * inp.tc0.w, round(trunc(v6223 ? asfloat(cb128_21y) : (float)v6411_r.x))));
                float v6446 = saturate((asfloat(v1353) - asfloat(v6424_r.y)) * (1.0f / (asfloat(v6424_r.z) - asfloat(v6424_r.y))));
                float v6453 = asfloat(v6424_r.x) * mad(v6439_s.x, 2.0f, -1.0f);
                float v6457 = asfloat(v6424_r.x) * mad(v6439_s.y, 2.0f, -1.0f);
                v6366 = mad(v6453, v6446, v6366);
                v6369 = mad(v6457, v6446, v6369);
                v6374 = mad(v6453, v6446, v6374);
                v6378 = mad(v6457, v6446, v6378);
            }
            v6465 = v6369; v6466 = v6366; v6467 = v6396; v6468 = v6399;
            v6469 = asuint(v6374); v6470 = asuint(v6378); v6471 = asuint(v6360); v6472 = asuint(v6342);
            v6473 = v6398; v6474 = v6324;
            v6475 = asuint(v6300); v6476 = asuint(v6294); v6477 = asuint(v6302);
            v6478 = asuint(v6252); v6479 = asuint(v6255); v6480 = asuint(v6403);
        }
        uint4 v6484_r = v1472.Load4(min((v1467 + 272u) + v1477, 0x7fffffc0u));
        float v6485 = asfloat(v6484_r.x), v6486 = asfloat(v6484_r.y), v6487 = asfloat(v6484_r.z);
        float v6494 = saturate(asfloat(v6484_r.w));
        v6786 = v6465; v6787 = v6466; v6788 = v6467; v6789 = v6468;
        v6790 = v6469; v6791 = v6470; v6792 = v6471; v6793 = v6472;
        v6794 = v6473; v6795 = v6474;
        v6799 = v6475; v6800 = v6476; v6801 = v6477;
        v6802 = v6478; v6803 = v6479; v6805 = v6480;
        if (0.0f < v6494) {
            uint v6507_r = open_table_bab(asuint(v694)).Load(min((v715 | 24u) + raw_shift_base(asuint(v694)), 0x7fffffc0u));
            bool v6525 = false;
            if ((v6507_r & 0x00020000u) != 0u) {
                v6525 = (((v1525.Load(raw_off(v1520, v1614)) >> 3u) & 1u) == 1u);
            }
            if (v6525) {
                uint4 v6531_r = v1472.Load4(min((v1467 + 288u) + v1477, 0x7fffffc0u));
                float3 dv = inp.tc10 - float3(asfloat(v6531_r.x), asfloat(v6531_r.y), asfloat(v6531_r.z));
                float v6548 = saturate(asfloat(0x40555555u) * mad(-sqrt(mad(dv.z, dv.z, mad(dv.x, dv.x, dv.y * dv.y))), 1.0f / asfloat(v6531_r.w), 1.0f)) * v6494;
                if (0.0f < v6548) {
                    uint v6556_r = v1472.Load(min((v1467 + 712u) + v1477, 0x7fffffc0u));
                    float v6580 = asfloat(v1472.Load(min((v1467 + 480u) + v1477, 0x7fffffc0u)));
                    uint cb128_21y = cbv_load(cb128_b, cb128_off, 340u);
                    float v6588 = v1481 * v6580;
                    float4 v6600_s = v6105.Sample(v249, float3(v6588 * inp.tc0.z, v6588 * inp.tc0.w, round(trunc((asfloat(cb128_21y) >= 0.0f) ? asfloat(cb128_21y) : (float)v6556_r))));
                    uint3 v6608_r = v1472.Load3(min((v1467 + 596u) + v1477, 0x7fffffc0u));
                    float v6618 = asfloat(v1472.Load(min((v1467 + 116u) + v1477, 0x7fffffc0u)));
                    float v6629 = asfloat(v1472.Load(min((v1467 + 144u) + v1477, 0x7fffffc0u)));
                    float v6619 = mad(v6485 - asfloat(v6476), v6548, asfloat(v6476));
                    float v6621 = mad(v6486 - asfloat(v6475), v6548, asfloat(v6475));
                    float v6570 = mad(v6487 - asfloat(v6477), v6548, asfloat(v6477));
                    float v6572 = mad(v6548, 1.0f - asfloat(v6472), asfloat(v6472));
                    float v6565 = mad(-v6548, v6474, v6474);
                    float v6568 = saturate(asfloat(v6480) - v6548);
                    float v6637 = saturate((v6548 - asfloat(v6608_r.y)) * (1.0f / (asfloat(v6608_r.z) - asfloat(v6608_r.y))));
                    float v6655 = mad(mad(asfloat(v6608_r.x) * mad(v6600_s.x, 2.0f, -1.0f), v6637, -v6467), v6548, v6467);
                    float v6656 = mad(mad(asfloat(v6608_r.x) * mad(v6600_s.y, 2.0f, -1.0f), v6637, -v6468), v6548, v6468);
                    float v6638 = exp2(lmul(v6618, log2(v6548)));
                    uint v6667 = 0u;
                    if (v6629 < v6638) {
                        v6667 = (v1472.Load(min(v3968, 0x7fffffc0u)) == 0u) ? asuint(v6638) : 0x3f800000u;
                    }
                    uint v6668 = v3679 * 76u;
                    uint v6676 = raw_shift_base(asuint(v3682));
                    ByteAddressBuffer v6681 = open_table_bab(asuint(v3682));
                    uint v6683_r = v6681.Load(raw_off(v6676, v6668 + 72u));
                    float v6694 = (asfloat(0x3b808081u) * asfloat(v6667)) * (float)(v6683_r & 255u);
                    v6788 = v6655; v6789 = v6656; v6793 = asuint(v6572); v6795 = v6565; v6805 = asuint(v6568);
                    if (asfloat(0x3c23d70au) < v6694) {
                        uint v6700_r = v1525.Load(raw_off(v1520, v1614));
                        uint v6708_r = v6681.Load(raw_off(v6676, v6668 + 32u));
                        float v6718 = asfloat(0x3b808081u) * (float)((v6683_r >> 8u) & 255u);
                        float v6720 = mad(asfloat(0x3c008081u), (float)((v6683_r >> 16u) & 255u), -1.0f);
                        float v6756 = (((v6700_r >> 4u) & 1u) == 1u) ? 1.0f : 0.0f;
                        float s0 = sqrt(v6619), s1 = sqrt(v6621), s2 = sqrt(v6570);
                        float v6757 = mad(v6756, mad(asfloat(0x3b808081u), (float)(v6708_r & 255u), -s0), s0);
                        float v6758 = mad(v6756, mad(asfloat(0x3b808081u), (float)((v6708_r >> 8u) & 255u), -s1), s1);
                        float v6759 = mad(v6756, mad(asfloat(0x3b808081u), (float)((v6708_r >> 16u) & 255u), -s2), s2);
                        v6798 = asuint(mad(v6757, v6694, asfloat(v5548)));
                        v6797 = asuint(mad(v6758, v6694, asfloat(v5546)));
                        v6796 = asuint(mad(v6759, v6694, asfloat(v5544)));
                        v6800 = asuint(v6718 * v6619);
                        v6799 = asuint(v6718 * v6621);
                        v6801 = asuint(v6718 * v6570);
                        v6804 = asuint(v6720);
                        v6806 = 8u;
                    } else {
                        v6800 = asuint(v6619);
                        v6799 = asuint(v6621);
                        v6801 = asuint(v6570);
                    }
                }
            }
        }
    }

    // --- Anisotropic Tangent Map ---
    bool v6808 = (cb129_w0 & 1024u) != 0u;
    bool v6812 = 0.0f < asfloat(v5543);
    bool v6813 = 0.0f < asfloat(v5542);
    bool v6815 = v6813 ? false : !v6812;
    uint v6869 = 0u, v6872 = v6806;
    float v6870 = 1.0f, v6871 = 0.0f;
    if (!v6808 && !v6815) {
        uint v6818 = v1502_r + v5569;
        uint v6822 = (((v6818 << 1u) + v6818) * 76u) + 44u;
        uint v6836_r = open_table_bab(asuint(v3682)).Load(raw_off(raw_shift_base(asuint(v3682)), v6822));
        float v6840 = mad(v1481, f16tof32(v6836_r), 0.0f);
        float4 v6853_s = open_tex2darr(asuint(v169)).Sample(v249, float3(v6840 * inp.tc0.z, v6840 * inp.tc0.w, (float)(v6836_r >> 24u)));
        v6869 = v6812 ? 1u : 0u;
        v6872 = v6812 ? (4u | v6806) : v6806;
        v6870 = mad(v6853_s.x, 2.0f, -1.0f);
        v6871 = mad(v6853_s.y, 2.0f, -1.0f);
    }

    // --- Glint / Sparkle Procedural Voronoi ---
    bool v6877 = ((cb129_w0 & 128u) == 0u) ? !(0.0f < v5566) : true;
    float v6880 = asfloat(t_tables.Load(tabA_w + 220u));
    float v8556 = v6788, v8557 = v6789;
    uint v8558 = v6793, v8559 = v6872;
    if (!v6877) {
        float v6888 = log2(asfloat(v6805));
        float v6892 = asfloat(v1472.Load(min((v1467 + 96u) + v1477, 0x7fffffc0u)));
        float v6898 = asfloat(v1472.Load(min((v1467 + 124u) + v1477, 0x7fffffc0u)));
        float v6904 = exp2(lmul(v6892, v6888));
        uint v6918 = 0u;
        if (v6898 < v6904) {
            v6918 = (v1472.Load(min((v1467 + 152u) + v1477, 0x7fffffc0u)) == 0u) ? asuint(v6904) : 0x3f800000u;
        }
        float v6921 = mad(v1481, inp.tc0.w, 256.0f);
        float v6923 = mad(v1481, inp.tc0.z, 256.0f);
        ByteAddressBuffer v6928 = open_table_bab(asuint(v6880));
        uint v6933 = raw_shift_base(asuint(v6880));
        float v6936 = asfloat(v6928.Load(1656u + v6933));
        float v6958 = max(1.0f, asfloat(0x45f09009u) * (1.0f / max(asfloat(0x38d1b717u), v5567 * v5567)));
        float v6970 = 1.0f / (float)(uint)ceil(sqrt(v6958));
        float v6979 = 1.0f / v6970;
        float v6978 = abs(ddy_coarse(v6921)) + abs(ddx_coarse(v6921));
        float v6983 = abs(ddy_coarse(v6923)) + abs(ddx_coarse(v6923));
        float v7001 = max(lmul(v6983, v6979), lmul(v6978, v6979));
        float v7021 = max(0.0f, log2(max(asfloat(0x38d1b717u), lmul(v6936, v7001))));
        float v7023 = (v5566 * v5566) * v5566;
        float v7025 = asfloat(v5565) * asfloat(v5565);
        uint v7027 = 1660u + v6933;
        uint v8542 = v6793;
        float v8543 = 0.0f;
        uint v8544 = 0u, v8545 = 0u;
        if (asfloat(0x38d1b717u) > v7021) {
            float inv0 = glint_rcp_refine(v6970, v6979);
            uint3 h0 = glint_voronoi_hash(v6923 * inv0, v6921 * inv0);
            float4 sp0 = glint_eval_sparkle(h0, v7023, v7025, v6928, v7027);
            v8545 = asuint(sp0.x);
            v8543 = sp0.y;
            v8544 = asuint(sp0.w);
        } else {
            float v7524 = exp2(-v7021);
            float v7536 = sqrt(mad(v7025 * v7023, 1.0f - v7524, asfloat(v6793) * asfloat(v6793)));
            float v7535 = lmul(v7524, asfloat(v5565));
            float v7538 = v7535 * v7535;
            v8542 = asuint(v7536);
            if (asfloat(0x38d1b717u) <= v7538) {
                float v7542 = floor(v7021);
                float v7545 = rdn_frac(v7021);
                float d0 = lmul(exp2(v7542), v6970);
                float inv_l0 = glint_rcp_refine(d0, 1.0f / d0);
                float4 sp0 = glint_eval_sparkle(glint_voronoi_hash(v6923 * inv_l0, v6921 * inv_l0), v7023, v7538, v6928, v7027);
                float d1 = lmul(exp2(1.0f + v7542), v6970);
                float inv_l1 = glint_rcp_refine(d1, 1.0f / d1);
                float4 sp1 = glint_eval_sparkle(glint_voronoi_hash(v6923 * inv_l1, v6921 * inv_l1), v7023, v7538, v6928, v7027);
                float bx = mad(sp1.x - sp0.x, v7545, sp0.x);
                float by = mad(sp1.y - sp0.y, v7545, sp0.y);
                float bz = mad(sp1.z - sp0.z, v7545, sp0.z);
                float inv_len = rsqrt(mad(bz, bz, mad(bx, bx, by * by)));
                v8545 = asuint(lmul(inv_len, bx));
                v8543 = lmul(inv_len, by);
                v8544 = (0.5f > v7545) ? asuint(sp0.w) : asuint(sp1.w);
            } else {
                v8543 = 0.0f;
                v8544 = 0x3f800000u;
                v8545 = 0u;
            }
        }
        bool v8547 = 0.0f < asfloat(v8544);
        v8556 = v8547 ? mad(asfloat(v8545), asfloat(v6918), v6788) : v6788;
        v8557 = v8547 ? mad(v8543, asfloat(v6918), v6789) : v6789;
        v8558 = v8542;
        v8559 = 256u | v6872;
    }

    // --- World-Space Tangent, Normal, Clearcoat Normal & Octahedron G-Buffer Encode ---
    float v8609 = 1.0f, v8610 = 0.0f, v8611 = 0.0f;
    if (!v6808 && !v6815) {
        float v8565 = mad(v6871, inp.tc5.w, 0.0f);
        float v8574 = mad(v8565, v389, v6870 * v373);
        float v8576 = mad(v6870, v389, -(v8565 * v373));
        float3 tv = mad(v8576, inp.tc5.xyz, v8574 * inp.tc6.xyz);
        float inv_t = rsqrt(mad(tv.z, tv.z, mad(tv.x, tv.x, tv.y * tv.y)));
        v8611 = lmul(inv_t, tv.x);
        v8610 = lmul(inv_t, tv.y);
        v8609 = lmul(inv_t, tv.z);
    }
    float v8613 = mad(v8557, inp.tc5.w, 0.0f);
    uint v8621 = (0u != v6869) ? v8559 : (507u & v8559);
    float v8623 = mad(v8613, v389, mad(v8556, v373, v6786));
    float v8625 = mad(v8556, v389, -lmul(v8613, v373));
    float v8633 = v8625 + v6787;
    uint v8630 = (32u < v5550) ? 0x00018000u : 32768u;
    uint v8637 = (asfloat(0x3c23d70au) >= asfloat(v5549)) ? v8621 : 2u;
    uint v8642 = v6813 ? v8630 : v8637;
    bool v8641 = 0.0f < asfloat(v5538);
    uint v8651 = v8641 ? 33280u : v8642;
    bool v8662 = (0.0f != asfloat(v5537)) || (0.0f != asfloat(v5539)) || (0.0f != asfloat(v5536));
    uint v8663 = v8662 ? 0u : (1u ^ (v8641 ? 1u : 0u));
    uint v8664 = v8662 ? 64u : v8651;
    float v8665 = sqrt(max(asfloat(0x38d1b717u), mad(-v8633, v8633, mad(-v8623, v8623, 1.0f))));
    bool v8670 = 0u != v8663;
    uint v8674 = v8670 ? v6803 : 0u;
    uint v8675 = v8670 ? v5558 : 0x3f800000u;
    uint v8680 = v8670 ? v6802 : 0u;
    uint v8684 = v8670 ? v5559 : 0x3f800000u;
    uint v8687 = v8670 ? v5557 : 0x3f800000u;
    uint v8688 = v8670 ? v8664 : (0x000183feu & v8664);
    float v8678 = mad(v8665, inp.tc4.x, mad(v8633, inp.tc5.x, mad(v8623, inp.tc6.x, 0.0f)));
    float v8676 = mad(v8665, inp.tc4.y, mad(v8633, inp.tc5.y, mad(v8623, inp.tc6.y, 0.0f)));
    float v8681 = mad(v8665, inp.tc4.z, mad(v8633, inp.tc5.z, mad(v8623, inp.tc6.z, 0.0f)));
    uint v8733 = v8688, v8734 = 0u, v8735 = 0x3f800000u, v8736 = 0u;
    if (v8670 && (0.0f < asfloat(v8680))) {
        float v8692 = mad(asfloat(v6791), inp.tc5.w, 0.0f);
        float v8703 = mad(v8692, v389, asfloat(v6790) * v373);
        float v8705 = mad(asfloat(v6790), v389, -(v8692 * v373));
        float v8724 = sqrt(max(asfloat(0x38d1b717u), mad(-v8705, v8705, mad(-v8703, v8703, 1.0f))));
        v8733 = 1u | v8688;
        v8734 = asuint(mad(v8724, inp.tc4.x, mad(v8705, inp.tc5.x, mad(v8703, inp.tc6.x, 0.0f))));
        v8736 = asuint(mad(v8724, inp.tc4.y, mad(v8705, inp.tc5.y, mad(v8703, inp.tc6.y, 0.0f))));
        v8735 = asuint(mad(v8724, inp.tc4.z, mad(v8705, inp.tc5.z, mad(v8703, inp.tc6.z, 0.0f))));
    }

    // --- Metallic / Dielectric Albedo Split, Distance Fog & Dither ---
    ByteAddressBuffer v8740 = open_table_bab(asuint(v6880));
    uint v8745 = raw_shift_base(asuint(v6880));
    uint2 v8747_r = v8740.Load2(1728u + v8745);
    float v8748 = asfloat(v8747_r.x), v8749 = asfloat(v8747_r.y);
    float v8767 = max(max(asfloat(v6800), asfloat(v6799)), asfloat(v6801));
    float v8776 = saturate(mad(asfloat(0x3d23d70au), asfloat(v6804), asfloat(0x3d23d70au)));
    float v8777 = 1.0f / (v8749 - v8748);
    uint v8783 = ((0x7fffffffu & asuint(v8777)) == 0x7f800000u) ? 0x7f800000u : asuint(v8777);
    float v8787 = saturate(asfloat(v8783) * (v8767 - v8748));
    float v8788 = v8787 * v8776;
    float v8794 = saturate(1.0f - v6795);
    float v8795 = mad(mad(v8776, -v8787, asfloat(v6799)), v6795, v8788);
    float v8796 = mad(mad(v8776, -v8787, asfloat(v6800)), v6795, v8788);
    float v8797 = mad(mad(v8776, -v8787, asfloat(v6801)), v6795, v8788);
    bool v8800 = (0.0f != v5552) || (0.0f != asfloat(v5553)) || (0.0f != asfloat(v5554)) || (0.0f != asfloat(v5555));
    float v8820 = saturate(1.0f - max(max(asfloat(v5555), asfloat(v5554)), asfloat(v5553)));
    float v8822 = v8800 ? mad(asfloat(v5555) - v8796, v5552, v8796) : v8796;
    float v8824 = v8800 ? mad(asfloat(v5554) - v8795, v5552, v8795) : v8795;
    float v8826 = v8800 ? mad(asfloat(v5553) - v8797, v5552, v8797) : v8797;
    float v8829 = v8800 ? mad(v8820 - v8794, v5552, v8794) : v8794;
    uint4 v8831_r = v8740.Load4(304u + v8745);
    uint2 v8837_r = v8740.Load2(320u + v8745);
    float v8832 = asfloat(v8831_r.x), v8833 = asfloat(v8831_r.y), v8834 = asfloat(v8831_r.z), v8835 = asfloat(v8831_r.w);
    float v8838 = asfloat(v8837_r.x), v8839 = asfloat(v8837_r.y);
    float v8847 = v8822 * v6794;
    float v8851 = v8824 * v6794;
    float v8867 = v8826 * v6794;
    float v8863 = (v8829 * asfloat(v6800)) * v6794;
    float v8859 = (v8829 * asfloat(v6799)) * v6794;
    float v8855 = (v8829 * asfloat(v6801)) * v6794;
    float v8870 = (asfloat(v6792) + 1.0f) * 0.5f;
    float v8874 = 1.0f / (v8835 - v8834);
    uint v8878 = ((0x7fffffffu & asuint(v8874)) == 0x7f800000u) ? 0x7f800000u : asuint(v8874);
    float v8881 = saturate(asfloat(v8878) * (inp.svPos.w - v8834));
    float v8884 = 1.0f - sqrt(abs(v8838));
    float v8889 = (v8838 > 0.0f) ? (1.0f / v8884) : v8884;
    float v8895 = lmul(v8839 - v8881, v8889);
    float v8910 = -1.0f + v8881;
    float v8918 = (v8839 > v8881)
        ? lmul(v8839 * v8881, 1.0f / (v8895 + v8881))
        : mad((v8910 == 0.0f) ? 0.0f : ((1.0f - v8839) * v8910), 1.0f / ((asfloat(0x3f800008u) - v8881) - v8895), 1.0f);
    uint v8921_r = v8740.Load(1520u + v8745);
    float v8935 = mad(v8833 - v8832, saturate(v8918), v8832);
    float v8941 = mad(-inp.tc4.z, mad(inp.tc3.z, v3670, 0.0f), mad(inp.tc4.x, -mad(inp.tc3.x, v3670, 0.0f), -mad(inp.tc4.y, mad(inp.tc3.y, v3670, 0.0f), 0.0f)));
    uint v8944_r = t_tables.Load(tabB_w + 24u);
    uint2 v8960_r = open_table_bab(v8944_r).Load2(68u + raw_shift_base(v8944_r));
    float v8967 = v8935 * (asfloat(0xbefcfcfdu) + v8870);
    float v8977 = max(asfloat(0x3e31ceafu), v8941);
    float v8978 = (float)((v8921_r + 19u) & 63u);
    float v8987 = mad(asfloat(0x3d897143u), mad(asfloat(0x40b2d2d8u), v8978, inp.svPos.x), asfloat(0x3bbf4590u) * mad(asfloat(0x40b2d2d8u), v8978, inp.svPos.y));
    float v8995 = rdn_frac(asfloat(0x4253ee82u) * rdn_frac(v8987));
    float v8992 = 1.0f / inp.tc19.w;
    float v9000 = lmul(inp.tc19.x, v8992);
    float v9004 = lmul(inp.tc19.y, v8992);
    float v8986 = asfloat(v8960_r.x) * 0.5f;
    float v9007 = asfloat(v8960_r.y) * 0.5f;
    float v9008 = mad(v8995, 2.0f, -1.0f);

    // --- Quad-Wide Material Extension Occupancy ---
    float q_655 = asfloat(QuadReadAcrossX(asuint(v655))) + v655;
    float q_538 = asfloat(QuadReadAcrossX(v5538)) + asfloat(v5538);
    float q_680 = asfloat(QuadReadAcrossX(v8680)) + asfloat(v8680);
    float q_543 = asfloat(QuadReadAcrossX(0x7fffffffu & v5543)) + abs(asfloat(v5543));
    float q_537 = asfloat(QuadReadAcrossX(v5537)) + asfloat(v5537);
    float q_536 = asfloat(QuadReadAcrossX(v5536)) + asfloat(v5536);
    float q_539 = asfloat(QuadReadAcrossX(v5539)) + asfloat(v5539);
    float q_549 = asfloat(QuadReadAcrossX(v5549)) + asfloat(v5549);
    uint  q_550 = QuadReadAcrossX(v5550) + v5550;
    uint v9115 = (0.0f < (q_655 + asfloat(QuadReadAcrossY(asuint(q_655))))) ? 1u : 0u;
    uint v9118 = (0.0f < (q_538 + asfloat(QuadReadAcrossY(asuint(q_538))))) ? 1u : 0u;
    uint v9119 = (0.0f < (q_680 + asfloat(QuadReadAcrossY(asuint(q_680))))) ? 1u : 0u;
    uint v9120 = (0.0f < (q_543 + asfloat(QuadReadAcrossY(asuint(q_543))))) ? 1u : 0u;
    uint v9117 = (0.0f < (q_549 + asfloat(QuadReadAcrossY(asuint(q_549))))) ? 1u : 0u;
    bool v9121 = (0.0f < (asfloat(QuadReadAcrossY(asuint(q_539))) + q_539))
              || (0.0f < (asfloat(QuadReadAcrossY(asuint(q_536))) + q_536))
              || (0.0f < (asfloat(QuadReadAcrossY(asuint(q_537))) + q_537));
    bool v9122 = (q_550 != (0u - QuadReadAcrossY(q_550)));
    uint v9123 = v9121 ? 1u : 0u;

    // --- Normal-Map AA Roughness (Native ddx_coarse / ddy_coarse) ---
    uint v9126 = 1u & v8733;
    uint v9192 = v8674;
    if (1u == v9126) {
        float aa_s = asfloat(v8740.Load(1568u + v8745));
        v9192 = asuint(normal_aa_roughness(float3(asfloat(v8734), asfloat(v8736), asfloat(v8735)), aa_s, asfloat(v8674)));
    }
    bool v9194 = (8u & v8733) == 0u;
    uint v9259 = v8558;
    uint v9318 = asuint(v686);
    if (v9194) {
        if ((128u & v8733) == 0u) {
            float aa_s = asfloat(v8740.Load(1568u + v8745));
            v9259 = asuint(normal_aa_roughness(float3(v8678, v8676, v8681), aa_s, asfloat(v8558)));
        }
    } else {
        float aa_s = asfloat(v8740.Load(1568u + v8745));
        v9318 = asuint(normal_aa_roughness(float3(v8678, v8676, v8681), aa_s, v686));
    }

    // --- Octahedral Normal Encode + Quantized Reconstruction ---
    float v9323 = 1.0f - asfloat(v9259);
    float v9326 = 1.0f / ((abs(v8676) + abs(v8678)) + abs(v8681));
    float v9331 = lmul(v8678, v9326);
    float v9335 = lmul(v8676, v9326);
    float v9338 = saturate(v8681 * (-v9326));
    float v9344 = mad(v8678, v9326, (0.0f <= v9331) ? v9338 : -v9338);
    float v9345 = mad(v8676, v9326, (0.0f <= v9335) ? v9338 : -v9338);
    uint v9348 = (uint)mad(2047.5f, v9344, 2047.5f);
    uint v9349 = (uint)mad(2047.5f, v9345, 2047.5f);
    uint v9353 = (v9349 << 12u) | v9348;
    uint v9350 = v9348 & 255u;
    uint v9356 = (v9353 >> 8u) & 255u;
    uint v9359 = (v9353 >> 16u) & 255u;
    float v9354 = asfloat(0x3b808081u) * (float)v9350;
    float v9362 = asfloat(0x3b808081u) * (float)v9356;
    float v9364 = asfloat(0x3b808081u) * (float)v9359;
    uint v9366 = (v9356 << 8u) | v9350;
    uint v9369 = (v9359 << 16u) | v9366;
    float v9374 = mad(asfloat(0x3a000801u), (float)(4095u & v9366), -1.0f);
    float v9375 = mad(asfloat(0x3a000801u), (float)ubfe_u32(12u, 12u, v9369), -1.0f);
    float v9381 = (1.0f - abs(v9374)) - abs(v9375);
    float v9388 = saturate(-v9381);
    float v9393 = ((0.0f <= v9374) ? -v9388 : v9388) + v9374;
    float v9394 = ((0.0f <= v9375) ? -v9388 : v9388) + v9375;
    float v9398 = rsqrt(mad(v9381, v9381, mad(v9393, v9393, v9394 * v9394)));
    float v9403 = lmul(v9393, v9398);
    float v9407 = lmul(v9394, v9398);
    float v9411 = (v9381 == 0.0f) ? 0.0f : (v9398 * v9381);

    uint v9414 = (0u != v9115) ? asuint(v655) : ((0u == v8733) ? 0x3f000000u : 0u);
    uint v9416 = (0u != v9115) ? 5u : 0u;
    bool v9438 = 0u != v9118;
    bool v9444 = (((v8733 >> 9u) & 1u) == 1u) && v9438;
    uint v9457 = v9444 ? v5538 : v9414;
    uint v9458 = v9444 ? (((v8733 >> 11u) & 16u) | 9u) : v9416;
    uint v9459 = 5u & v8733;
    bool v9460 = 0u != v9119;
    bool v9461 = 0u != v9120;
    bool v9462 = 5u == v9459;
    bool v9463 = !v9460;
    bool v9465 = (v9462 && v9461) ? v9463 : true;
    uint v9472 = v5545 & 255u;
    uint v9601 = asuint(v652), v9602 = v9459, v9603 = v5536, v9604 = v5537;
    uint v9605 = v5538, v9606 = v5539, v9607 = asuint(v9407), v9608 = v5542;
    uint v9609 = v5543, v9610 = v6796, v9611 = v9457, v9612 = v9123;
    if (!v9465) {
        float3 t1, t2;
        frisvad_onb(v9403, v9407, v9411, t1, t2);
        float v9475 = mad(v8995, asfloat(0x3d020821u), asfloat(0xbc820821u));
        float v9517 = mad(v8609, t2.z, mad(v8611, t2.x, lmul(v8610, t2.y)));
        float v9521 = mad(v8609, t1.z, mad(v8611, t1.x, lmul(v8610, t1.y)));
        float v9519 = mad(asfloat(v8735), t2.z, mad(asfloat(v8734), t2.x, lmul(asfloat(v8736), t2.y)));
        float v9524 = mad(asfloat(v8735), t1.z, mad(asfloat(v8734), t1.x, lmul(asfloat(v8736), t1.y)));
        float v9552 = mad(asfloat(v8735), v9411, mad(asfloat(v8734), v9403, lmul(asfloat(v8736), v9407)));
        float v9555 = asfloat(0x3c820821u) * (float)(int)(uint)(int)(63.0f * clamp(mad(asfloat(0x3fb504f3u), v9517, v9475), -1.0f, 1.0f));
        float v9558 = asfloat(0x3c820821u) * (float)(int)(uint)(int)(63.0f * clamp(mad(asfloat(0x3fb504f3u), v9521, v9475), -1.0f, 1.0f));
        float v9561 = abs(v9555), v9562 = abs(v9558);
        bool v9563 = v9561 < v9562;
        bool v9576 = 0.0f > (v9558 * v9555);
        uint v9590 = ((v9576 ? !v9563 : v9563) ? 1u : 0u) | (v9576 ? 2u : 0u);
        float v9588 = 1.0f / ((abs(v9524) + v9552) + abs(v9519));
        v9601 = asuint(mad((v9524 - v9519) * 0.5f, v9588, 0.5f));
        v9602 = asuint(mad((v9519 + v9524) * 0.5f, v9588, 0.5f));
        v9608 = asuint(mad(asfloat(0x3e808081u), (float)v9590, asfloat(0x3e7cfcfdu) * min(v9561, v9562)));
        v9611 = asuint(mad(asfloat(0x3efefeffu), asfloat(v8680), asfloat(0x3f008081u) * (float)v9472));
        v9612 = 13u;
    }
    // --- Section 26: Material Extension Packing (ROBDD-collapsed 14-arm cascade) ---
    bool v9615 = 0u != v9126;
    bool v9627 = (v8733 & 65536u) == 0u;
    uint v12612 = 0u, v12613 = 0u, v12614 = 0u, v12615 = 0u, v12616 = 0u, v12617 = 0u;
    [branch] if (v9462 && v9461 && v9460) { // arm0
        v12612 = v9601;
        v12613 = v9602;
        v12614 = v9608;
        v12615 = v9611;
        v12616 = v9612;
        v12617 = v9192;
    }
    else if (v9460 && ((v8733 & 32769u) == 32769u) && v9122) { // arm1
        float3 t1, t2;
        frisvad_onb(v9403, asfloat(v9607), v9411, t1, t2);
        uint v9647 = 248u & ((v5550 << 3u) + 248u);
        if (v9627) {
            float v9672 = mad(v8995, asfloat(0x3c008081u), asfloat(0xbb808081u));
            float v9675 = mad(v8609, t2.z, mad(v8611, t2.x, lmul(v8610, t2.y)));
            float v9676 = mad(v8609, t1.z, mad(v8611, t1.x, lmul(v8610, t1.y)));
            float v9703 = asfloat(0x3b808081u) * (float)(int)(uint)(int)(255.0f * clamp(mad(asfloat(0x3fb504f3u), v9675, v9672), -1.0f, 1.0f));
            float v9704 = asfloat(0x3b808081u) * (float)(int)(uint)(int)(255.0f * clamp(mad(asfloat(0x3fb504f3u), v9676, v9672), -1.0f, 1.0f));
            float v9705 = abs(v9703), v9706 = abs(v9704);
            uint v9730 = v9647 | ((v9705 < v9706) ? 1u : 0u) | ((0.0f > v9703) ? 2u : 0u) | ((0.0f > v9704) ? 4u : 0u);
            v12612 = v9192;
            v12613 = asuint(min(v9705, v9706));
            v12614 = v9608;
            v12615 = asuint(mad(asfloat(0x3efefeffu), asfloat(v8680), asfloat(0x3f008081u) * (float)v9472));
            v12616 = 14u;
            v12617 = asuint(asfloat(0x3b808081u) * (float)v9730);
        } else {
            float v9759 = mad(v8995, asfloat(0x3e088889u), asfloat(0xbd888889u));
            float v9774 = mad(asfloat(v8735), v9411, mad(asfloat(v8734), v9403, asfloat(v8736) * asfloat(v9607)));
            float v9777 = mad(asfloat(v8735), t1.z, mad(asfloat(v8734), t1.x, asfloat(v8736) * t1.y));
            float v9786 = mad(asfloat(v8735), t2.z, mad(asfloat(v8734), t2.x, asfloat(v8736) * t2.y));
            uint v9788 = (uint)(15.0f * saturate(v9759 + asfloat(v8680)));
            uint v9791 = (uint)(15.0f * saturate(asfloat(v9192) + v9759));
            float v9792 = 1.0f / ((abs(v9777) + v9774) + abs(v9786));
            v12612 = asuint(mad((v9777 - v9786) * 0.5f, v9792, 0.5f));
            v12613 = asuint(mad((v9786 + v9777) * 0.5f, v9792, 0.5f));
            v12614 = v9608;
            v12615 = asuint(asfloat(0x3b808081u) * (float)(((v9791 << 4u) | v9788) & 255u));
            v12616 = 15u;
            v12617 = asuint(asfloat(0x3b808081u) * (float)((v9647 | v5545) & 255u));
        }
    }
    else if (v9460 && ((v8733 & 3u) == 3u) && (v9117 != 0u)) { // arm2
        float3 t1, t2;
        frisvad_onb(v9403, asfloat(v9607), v9411, t1, t2);
        float v9885 = mad(v8995, asfloat(0x3e088889u), asfloat(0xbd888889u));
        float v9864 = mad(asfloat(v8735), v9411, mad(asfloat(v8734), v9403, asfloat(v8736) * asfloat(v9607)));
        float v9904 = mad(asfloat(v8735), t1.z, mad(asfloat(v8734), t1.x, lmul(asfloat(v8736), t1.y)));
        float v9908 = mad(asfloat(v8735), t2.z, mad(asfloat(v8734), t2.x, lmul(asfloat(v8736), t2.y)));
        uint v9915 = (uint)(15.0f * saturate(v9885 + asfloat(v8680)));
        uint v9916 = (uint)(15.0f * saturate(asfloat(v9192) + v9885));
        float v9922 = 1.0f / ((abs(v9904) + v9864) + abs(v9908));
        v12612 = asuint(mad((v9904 - v9908) * 0.5f, v9922, 0.5f));
        v12613 = asuint(mad((v9908 + v9904) * 0.5f, v9922, 0.5f));
        v12614 = asuint(asfloat(0x3eaaaaabu) * asfloat(v5549));
        v12615 = asuint(asfloat(0x3b808081u) * (float)(((v9916 << 4u) | v9915) & 255u));
        v12616 = 16u;
        v12617 = asuint(mad(asfloat(0x3efefeffu), saturate(asfloat(v5547)), asfloat(0x3f008081u) * (float)v9472));
    }
    else if ((v8733 & 12u) == 12u) { // arm4
        float3 t1, t2;
        frisvad_onb(v9403, asfloat(v9607), v9411, t1, t2);
        float v10086 = mad(v8995, asfloat(0x3c810204u), asfloat(0xbc010204u));
        float v10106 = mad(v8609, t2.z, mad(v8611, t2.x, lmul(v8610, t2.y)));
        float v10107 = mad(v8609, t1.z, mad(v8611, t1.x, lmul(v8610, t1.y)));
        float v10139 = asfloat(0x3c010204u) * (float)(int)(uint)(int)(127.0f * clamp(mad(asfloat(0x3fb504f3u), v10106, v10086), -1.0f, 1.0f));
        float v10141 = asfloat(0x3c010204u) * (float)(int)(uint)(int)(127.0f * clamp(mad(asfloat(0x3fb504f3u), v10107, v10086), -1.0f, 1.0f));
        float v10147 = abs(v10139), v10148 = abs(v10141);
        bool v10149 = v10147 < v10148;
        bool v10159 = 0.0f > (v10141 * v10139);
        float v10163 = v10159 ? -asfloat(v9609) : asfloat(v9609);
        float v10173 = mad(asfloat(0x3f008081u), (v10159 ? !v10149 : v10149) ? 1.0f : 0.0f, mad(asfloat(0x3e7efeffu), v10163, asfloat(0x3e7efeffu)));
        float v10128 = mad(v8995, asfloat(0x3c9e8e0au), asfloat(0xbc1e8e0au));
        uint v10208 = (uint)(31.0f * encode_srgb_channel(saturate(v10128 + asfloat(v6798))));
        uint v10209 = (uint)(31.0f * encode_srgb_channel(saturate(v10128 + asfloat(v6797))));
        uint v10210 = (uint)(31.0f * encode_srgb_channel(saturate(v10128 + asfloat(v9610))));
        uint v10214 = (v10210 << 10u) | (v10209 << 5u) | v10208;
        v12612 = asuint(asfloat(0x3b808081u) * (float)((v10214 >> 8u) & 255u));
        v12613 = asuint(asfloat(0x3b808081u) * (float)(v10214 & 255u));
        v12614 = asuint(min(v10147, v10148));
        v12615 = v9611;
        v12616 = 18u;
        v12617 = asuint(v10173);
    }
    else if ((v8733 & 10u) == 10u) { // arm5
        v12612 = v9601;
        v12613 = asuint(saturate(asfloat(v5547)));
        v12614 = 0x3f800000u;
        v12615 = v9611;
        v12616 = 20u;
        v12617 = asuint(lmul(asfloat(0x3eaaaaabu), asfloat(v5549)));
    }
    else if (((v8733 & 576u) == 576u) && v9438 && (v9612 != 0u)) { // arm6
        uint v10271 = table_word_w(tabA_w, 164u);
        float v10287 = asfloat(open_table_bab(v10271).Load(4u + raw_shift_base(v10271)));
        float4 p = pack_rgb9e5_bytes(v10287 * asfloat(v9604), v10287 * asfloat(v9603), v10287 * asfloat(v9607), 0u);
        v12612 = asuint(p.w);
        v12613 = asuint(p.z);
        v12614 = asuint(p.x);
        v12615 = v9605;
        v12616 = 23u;
        v12617 = asuint(p.y);
    }
    else if (v9122 && ((v8733 & 32832u) == 32832u)) { // arm7
        uint v10271 = table_word_w(tabA_w, 164u);
        float v10454 = asfloat(open_table_bab(v10271).Load(4u + raw_shift_base(v10271)));
        float3 t1, t2;
        frisvad_onb(v9403, asfloat(v9607), v9411, t1, t2);
        uint v10480 = (uint)(float)((0xffffffffu + v5550) & 7u);
        uint extra = (1u & v10480) | (512u & (v10480 << 8u)) | (0x00040000u & (v10480 << 16u));
        float4 p = pack_rgb9e5_bytes(v10454 * asfloat(v9604), v10454 * asfloat(v9603), v10454 * asfloat(v9607), extra);
        float v10469 = mad(v8995, asfloat(0x3d842108u), asfloat(0xbd042108u));
        float v10596 = mad(v8609, t2.z, mad(v8611, t2.x, lmul(v8610, t2.y)));
        float v10598 = mad(v8609, t1.z, mad(v8611, t1.x, lmul(v8610, t1.y)));
        float v10647 = asfloat(0x3d042108u) * (float)(int)(uint)(int)(31.0f * clamp(mad(asfloat(0x3fb504f3u), v10596, v10469), -1.0f, 1.0f));
        float v10649 = asfloat(0x3d042108u) * (float)(int)(uint)(int)(31.0f * clamp(mad(asfloat(0x3fb504f3u), v10598, v10469), -1.0f, 1.0f));
        float v10655 = abs(v10647), v10656 = abs(v10649);
        uint v10678 = ((0.0f > v10647) ? 2u : 0u) | ((v10655 < v10656) ? 1u : 0u) | ((0.0f > v10649) ? 4u : 0u);
        v12612 = asuint(p.w);
        v12613 = asuint(p.z);
        v12614 = asuint(p.x);
        v12615 = asuint(mad(asfloat(0x3e008081u), (float)v10678, asfloat(0x3df8f8f9u) * min(v10655, v10656)));
        v12616 = 24u;
        v12617 = asuint(p.y);
    }
    else if (v9460 && v9615) { // arm9
        float v10775 = 1.0f / ((abs(asfloat(v8736)) + abs(asfloat(v8734))) + abs(asfloat(v8735)));
        float v10780 = lmul(asfloat(v8734), v10775);
        float v10786 = lmul(asfloat(v8736), v10775);
        float v10783 = saturate(asfloat(v8735) * (-v10775));
        float v10814 = mad(asfloat(v8734), v10775, (0.0f <= v10780) ? v10783 : -v10783);
        float v10820 = mad(asfloat(v8736), v10775, (0.0f <= v10786) ? v10783 : -v10783);
        uint v10822 = (uint)mad(2047.5f, v10814, 2047.5f);
        uint v10826 = (uint)mad(2047.5f, v10820, 2047.5f);
        uint v10828 = (v10826 << 12u) | v10822;
        v12612 = asuint(asfloat(0x3b808081u) * (float)((v10828 >> 16u) & 255u));
        v12613 = asuint(asfloat(0x3b808081u) * (float)((v10828 >> 8u) & 255u));
        v12614 = v9192;
        v12615 = asuint(mad(asfloat(0x3efefeffu), asfloat(v8680), asfloat(0x3f008081u) * (float)(v5545 & 255u)));
        v12616 = 1u;
        v12617 = asuint(asfloat(0x3b808081u) * (float)(v10822 & 255u));
    }
    else if (!v9194) { // arm10
        v12612 = v9318;
        v12613 = v9610;
        v12614 = v6798;
        v12615 = v9611;
        v12616 = 7u;
        v12617 = v6797;
    }
    else if (v9461 && ((v8733 & 4u) != 0u)) { // arm11
        float3 t1, t2;
        frisvad_onb(v9403, asfloat(v9607), v9411, t1, t2);
        float v11061 = mad(v8995, asfloat(0x3c810204u), asfloat(0xbc010204u));
        float v11062 = mad(v8609, t1.z, mad(v8611, t1.x, lmul(v8610, t1.y)));
        float v11063 = mad(v8609, t2.z, mad(v8611, t2.x, lmul(v8610, t2.y)));
        float v11090 = asfloat(0x3c010204u) * (float)(int)(uint)(int)(127.0f * clamp(mad(asfloat(0x3fb504f3u), v11062, v11061), -1.0f, 1.0f));
        float v11091 = asfloat(0x3c010204u) * (float)(int)(uint)(int)(127.0f * clamp(mad(asfloat(0x3fb504f3u), v11063, v11061), -1.0f, 1.0f));
        float v11098 = abs(v11091), v11099 = abs(v11090);
        bool v11100 = v11098 < v11099;
        bool v11110 = 0.0f > (v11090 * v11091);
        float v11114 = v11110 ? -asfloat(v9609) : asfloat(v9609);
        v12612 = 0u;
        v12613 = 0u;
        v12614 = asuint(min(v11098, v11099));
        v12615 = v9611;
        v12616 = 2u;
        v12617 = asuint(mad(asfloat(0x3f008081u), (v11110 ? !v11100 : v11100) ? 1.0f : 0.0f, mad(asfloat(0x3e7efeffu), v11114, asfloat(0x3e7efeffu))));
    }
    else if ((v9117 != 0u) && ((v8733 & 2u) != 0u)) { // arm12
        v12612 = 0x3f800000u;
        v12613 = asuint(saturate(asfloat(v5547)));
        v12614 = 0x3f800000u;
        v12615 = v9611;
        v12616 = 3u;
        v12617 = asuint(lmul(asfloat(0x3eaaaaabu), asfloat(v5549)));
    }
    else if (v9122 && ((v8733 & 32768u) != 0u)) { // arm13
        uint v11465 = 248u & ((v5550 << 3u) + 248u);
        if (v9627) {
            float3 t1, t2;
            frisvad_onb(v9403, asfloat(v9607), v9411, t1, t2);
            float v11636 = mad(v8995, asfloat(0x3c008081u), asfloat(0xbb808081u));
            float v11656 = mad(v8609, t2.z, mad(v8611, t2.x, lmul(v8610, t2.y)));
            float v11657 = mad(v8609, t1.z, mad(v8611, t1.x, lmul(v8610, t1.y)));
            float v11684 = asfloat(0x3b808081u) * (float)(int)(uint)(int)(255.0f * clamp(mad(asfloat(0x3fb504f3u), v11656, v11636), -1.0f, 1.0f));
            float v11685 = asfloat(0x3b808081u) * (float)(int)(uint)(int)(255.0f * clamp(mad(asfloat(0x3fb504f3u), v11657, v11636), -1.0f, 1.0f));
            float v11687 = abs(v11684), v11688 = abs(v11685);
            uint v11709 = v11465 | ((v11687 < v11688) ? 1u : 0u) | ((0.0f > v11684) ? 2u : 0u) | ((0.0f > v11685) ? 4u : 0u);
            v12612 = v9318;
            v12613 = asuint(min(v11687, v11688));
            v12614 = v9608;
            v12615 = v9611;
            v12616 = 11u;
            v12617 = asuint(asfloat(0x3b808081u) * (float)v11709);
        } else {
            v12612 = v9318;
            v12613 = v9610;
            v12614 = v9608;
            v12615 = v9611;
            v12616 = 12u;
            v12617 = asuint(asfloat(0x3b808081u) * (float)(v11465 & 255u));
        }
    }
    else if ((v9612 != 0u) && ((v8733 & 64u) != 0u)) { // arm14
        uint v10271 = table_word_w(tabA_w, 164u);
        float v11980 = asfloat(open_table_bab(v10271).Load(4u + raw_shift_base(v10271)));
        float4 p = pack_rgb9e5_bytes(v11980 * asfloat(v9604), v11980 * asfloat(v9603), v11980 * asfloat(v9606), 0u);
        v12612 = asuint(p.w);
        v12613 = asuint(p.z);
        v12614 = asuint(p.x);
        v12615 = v9611;
        v12616 = 4u;
        v12617 = asuint(p.y);
    }
    else { // arm15
        v12612 = 0u;
        v12613 = 0u;
        v12614 = 0u;
        v12615 = v9611;
        v12616 = ((v8733 & 262144u) == 0u) ? v9458 : 28u;
        v12617 = 0u;
    }

    // --- Final G-Buffer Packing (6 RTs) ---
    uint v12621 = ((0u != v8733) && (0u == v12616)) ? 0x3f000000u : v12615;
    float v12660 = v8863, v12661 = v8859, v12662 = v8855;
    float v12663 = v8867, v12664 = v8851, v12665 = v8847;
    if (!(v9615 ? v9463 : true)) {
        float d0 = (asfloat(0x3b808081u) * (1.0f - asfloat(v8684))) * v9008;
        float d1 = (asfloat(0x3b808081u) * (1.0f - asfloat(v8675))) * v9008;
        float d2 = (asfloat(0x3b808081u) * (1.0f - asfloat(v8687))) * v9008;
        v12660 = saturate(mad(asfloat(v8684), v8863, d0));
        v12665 = saturate(mad(v8847, asfloat(v8684), d0));
        v12661 = saturate(mad(asfloat(v8675), v8859, d1));
        v12664 = saturate(mad(v8851, asfloat(v8675), d1));
        v12662 = saturate(mad(asfloat(v8687), v8855, d2));
        v12663 = saturate(mad(v8867, asfloat(v8687), d2));
    }
    uint v12671_r = v8740.Load(1804u + v8745);
    float v12698 = lmul(v8967, 1.0f / lmul(v8833, asfloat(0x40384a12u) * v8977));
    float v12686 = mad(v8995, asfloat(0x3c008081u), asfloat(0xbb808081u));
    float v12689 = (float)(v12616 & 255u);
    float v12690 = asfloat(0x3b808081u) * (float)((asuint(v48) >> 8u) & 255u);
    float v12708 = asfloat(0x3b808081u) * (float)(asuint(v48) & 255u);
    float v12691 = (v9000 - inp.svPos.x) + v8986;
    float v12720 = (v9004 - inp.svPos.y) + v9007;
    float v12711 = sqrt(1.0f - sqrt(1.0f - v12665));
    float v12715 = sqrt(1.0f - sqrt(1.0f - v12664));
    float v12719 = sqrt(1.0f - sqrt(1.0f - v12663));
    uint v12714 = (0x80000000u & asuint(v12698)) | (0x7fffffffu & asuint(sqrt(abs(v12698))));
    float v12727 = saturate(saturate(mad(asfloat(v12714), 0.5f, 0.5f)) + v12686);
    float v12725 = saturate(v12686);
    float v12762 = v12689;
    if ((v12671_r & 0x00200000u) != 0u) {
        uint v12740_r = open_table_bab(asuint(v694)).Load(min((v715 | 24u) + raw_shift_base(asuint(v694)), 0x7fffffc0u));
        uint v12755 = 0u;
        if ((v12740_r & 0x00020000u) != 0u) {
            v12755 = 128u & (v1525.Load(raw_off(v1520, v1614)) << 4u);
        }
        v12762 = (float)((((uint)v12689 & 127u) | v12755) & 255u);
    }
    PSOutput o;
    o.rt0 = float4(v12660, v12661, v12662, asfloat(0x3b808081u) * v12762);
    o.rt1 = float4(v9323, v9354, v9362, v9364);
    o.rt2 = float4(v12711, v12715, v12719, asfloat(v12621));
    o.rt3 = float4(v12727, v12725, v12708, v12690);
    o.rt4 = float2(v12691, v12720);
    o.rt5 = float4(asfloat(v12614), asfloat(v12617), asfloat(v12613), asfloat(v12612));
    return o;
}
