// 8bbcbda6008eaa37, compute: CS_Gather_Classified_2 (class 2 = 0b00010, Wave=NONE).
#include "view_heap_layout.hlsli" // REQUIRED top-level for apps/larp/build.rs 2M heap-2097152/ build!
#define GATHER_CLASS 2u
#define GATHER_BIT2 0
#define GATHER_HAS_LOCAL_VOLUMES 0
#include "gather_classified_xe2.hlsli"
