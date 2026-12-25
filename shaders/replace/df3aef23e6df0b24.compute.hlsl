// df3aef23e6df0b24, compute: CS_Gather_Classified_6 (class 6 = 0b00110, Wave=NONE).
#include "view_heap_layout.hlsli" // REQUIRED top-level for apps/larp/build.rs 2M heap-2097152/ build!
#define GATHER_CLASS 6u
#define GATHER_BIT2 1
#define GATHER_HAS_LOCAL_VOLUMES 0
#include "gather_classified_xe2.hlsli"
