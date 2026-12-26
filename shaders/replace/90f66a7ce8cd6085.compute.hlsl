// 90f66a7ce8cd6085, compute: CS_Gather_Classified_7 (class 7 = 0b00111, pinned [WaveSize(32)]).
#include "view_heap_layout.hlsli" // REQUIRED top-level for apps/larp/build.rs 2M heap-2097152/ build!
#define GATHER_CLASS 7u
#define GATHER_BIT2 1
#define GATHER_HAS_LOCAL_VOLUMES 1
#include "gather_classified_xe2.hlsli"
