//! More recording threads than the title's build has: eight, or what
//! `LARP_SUBRENDER_WORKERS` asks (6 to 8; 5 leaves the title as it is).
//!
//! The title records its parallel render phases on five threads, a count
//! compiled into it: its per-thread data are static arrays of five (by the
//! index byte in the thread's TLS block) or six (by index + flag, the
//! render thread first), addressed from some four thousand instructions,
//! and a setter called off those threads changes all six elements with
//! code written out six times. What is done about each, before the title
//! runs (the arrays first, the count last):
//!
//! 1. Every such array is moved to memory near the image with room behind
//!    it, and every instruction that addresses it is aimed there
//!    (`larp_loader::move_data`, which finds them itself and refuses on
//!    a count the build's table does not give). The first elements stay as
//!    they are laid out, so the title's code for its own five is unchanged.
//! 2. An added thread gets an index byte the build never used
//!    (`larp_game::subrender`, `added`), so its elements lie in that
//!    room, and the title's indexed code serves it as written.
//! 3. The setters that change "all six" are detoured to a thunk that runs
//!    each again for every added element (`larp_loader`, `replay`), from
//!    the first start of the recording threads on.
//! 4. What the title counts or encodes by thread: the count itself, the
//!    index byte a thread is given, the waiter's tag in a task's budget
//!    word (the thread's number, so it stays in four bits), the ranks that
//!    have a page reservation, and the mask of slots its contexts take in
//!    the textures' state records (a byte: eight threads at most). A record
//!    has two pointers for each of five such slots; an added thread's are
//!    kept here, by the record's address (`track_cell`).
//! 5. Arrays inside objects (the particle manager's, the async queue's
//!    events, the render-phase objects' viewports): the object is made
//!    longer and the added elements lie behind its end, or the array is
//!    used at its end. Where the title builds or rewrites an array element
//!    by element, with code written out for five, the added elements are
//!    done right after its last (`larp_loader::call_after`): the same
//!    call, or a copy of the last element where the title makes them alike.
//!
//! Async compute is turned off by the title's own switch: each recording
//! thread would have a second context for it, and the title has twelve
//! track slots for all its contexts (the render thread's and five threads'
//! two each are eleven).
//!
//! After the arrays are moved, a step that fails leaves the title's count
//! at five: the moved arrays alone change nothing it does.

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};
use std::sync::atomic::{AtomicU8, AtomicU64, AtomicUsize, Ordering};

use larp_game::subrender::{Act, By, Fill, Subrender, Table};

/// The build's recording threads, and the elements it has by slot.
const BUILT: usize = 5;

struct Live {
    table: &'static Subrender,
    base: usize,
    /// Where each of the table's arrays is now.
    homes: Vec<usize>,
    /// The index bytes of the threads added.
    added: &'static [u8],
}

static LIVE: OnceLock<Live> = OnceLock::new();

/// The element of an added thread (its number among the added ones, its
/// index byte) in an array addressed by `by`.
fn element(by: By, k: usize, index: u8) -> usize {
    match by {
        By::Slot => index as usize + 1,
        By::Worker => index as usize,
        By::Thread | By::Rank => BUILT + k,
    }
}

/// The elements the build has in an array, and the elements it gets.
fn elements(by: By, highest: u8) -> (usize, usize) {
    match by {
        By::Slot => (BUILT + 1, highest as usize + 2),
        By::Worker => (BUILT, highest as usize + 1),
        By::Thread | By::Rank => (BUILT, 16),
    }
}

/// The bytes a moved array gets: every row where it is, and the last one
/// as long as the highest element needs.
fn room(t: &Table, highest: u8) -> usize {
    let (built, all) = elements(t.by, highest);
    t.len - built * t.stride + all * t.stride
}

impl Live {
    /// Calls `each` with the address of every added thread's element in
    /// every row of array `i`, and of the build's last element in that row.
    fn added_elements(&self, i: usize, mut each: impl FnMut(usize, usize)) {
        let t = &self.table.tables[i];
        let (built, _) = elements(t.by, 0);
        for &row in t.rows {
            let first = self.homes[i] + row;
            for (k, &index) in self.added.iter().enumerate() {
                each(first + element(t.by, k, index) * t.stride, first + (built - 1) * t.stride);
            }
        }
    }
}

const SHARDS: usize = 64;
const TRACK_TLS_SLOTS: usize = 256;
const VIEW_TLS_SLOTS: usize = 64;

type TrackCells = &'static [AtomicU64; 6];
type ShadowViewKey = (usize, usize, usize);

#[repr(align(64))]
struct Shard<K, V>(RwLock<Option<HashMap<K, V>>>);

impl<K, V> Shard<K, V> {
    const fn new() -> Self {
        Self(RwLock::new(None))
    }
}

#[inline]
fn hash_track_key(entry: usize) -> u64 {
    let mut x = (entry as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x ^= x >> 30;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

#[inline]
fn hash_view_key(key: ShadowViewKey) -> u64 {
    let mut x = (key.0 as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x ^= (key.1 as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = x.rotate_left(27).wrapping_add(key.2 as u64);
    x ^= x >> 30;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

/// The pointers a texture's state record would hold for the queue slots
/// behind the build's five (two for each: `first_use_rec`, `worker_xrec`),
/// by the record's address. A record's cells are never taken away: the
/// title clears a record it allocates, and so are they then.
static TRACK: [Shard<usize, TrackCells>; SHARDS] = [const { Shard::new() }; SHARDS];

thread_local! {
    /// Per-thread direct-mapped cache of permanent leaked `TRACK` cell arrays,
    /// keyed by the full record address (`entry`).
    static TRACK_CACHE: [Cell<(usize, Option<TrackCells>)>; TRACK_TLS_SLOTS] =
        const { [const { Cell::new((0, None)) }; TRACK_TLS_SLOTS] };

    /// Per-thread direct-mapped cache of permanent leaked `SHADOW_VIEWS`
    /// destination allocations, keyed by the full `(row, scaled >> 4, index)`.
    /// Never caches source pointers or copied view bytes.
    static VIEW_CACHE: [Cell<(ShadowViewKey, usize)>; VIEW_TLS_SLOTS] =
        const { [const { Cell::new(((0, 0, 0), 0)) }; VIEW_TLS_SLOTS] };
}

/// Cached CPU + OS XSAVE AVX support for the assembly trampolines:
/// `0` = uninitialized, `1` = SSE fallback, `2` = AVX (`vmovups` + `vzeroupper`).
static AVX_STATE: AtomicU8 = AtomicU8::new(0);

fn init_avx_state() -> u8 {
    let state = if std::arch::is_x86_feature_detected!("avx") { 2 } else { 1 };
    AVX_STATE.store(state, Ordering::Release);
    state
}

#[cfg(test)]
static TEST_CLOBBER_SIMD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
static TEST_LAST_CALLEE_RFLAGS: AtomicU64 = AtomicU64::new(u64::MAX);

#[cfg(test)]
#[inline(never)]
fn maybe_clobber_simd_for_test() {
    let flags: u64;
    unsafe {
        std::arch::asm!(
            "pushfq",
            "pop {0}",
            out(reg) flags,
            options(preserves_flags),
        );
    }
    TEST_LAST_CALLEE_RFLAGS.store(flags, Ordering::SeqCst);
    if !TEST_CLOBBER_SIMD.load(Ordering::Relaxed) {
        return;
    }
    if AVX_STATE.load(Ordering::Relaxed) == 2 && std::arch::is_x86_feature_detected!("avx") {
        // Clobber all 256 bits of volatile ymm0..5 and the volatile upper 128
        // bits of ymm6..15 (leaving Win64 non-volatile lower xmm6..15 intact),
        // then execute vzeroupper.
        unsafe {
            std::arch::asm!(
                "vpcmpeqd xmm0, xmm0, xmm0",
                "vinsertf128 ymm0, ymm0, xmm0, 1",
                "vmovdqa ymm1, ymm0",
                "vmovdqa ymm2, ymm0",
                "vmovdqa ymm3, ymm0",
                "vmovdqa ymm4, ymm0",
                "vmovdqa ymm5, ymm0",
                "vinsertf128 ymm6, ymm6, xmm0, 1",
                "vinsertf128 ymm7, ymm7, xmm0, 1",
                "vinsertf128 ymm8, ymm8, xmm0, 1",
                "vinsertf128 ymm9, ymm9, xmm0, 1",
                "vinsertf128 ymm10, ymm10, xmm0, 1",
                "vinsertf128 ymm11, ymm11, xmm0, 1",
                "vinsertf128 ymm12, ymm12, xmm0, 1",
                "vinsertf128 ymm13, ymm13, xmm0, 1",
                "vinsertf128 ymm14, ymm14, xmm0, 1",
                "vinsertf128 ymm15, ymm15, xmm0, 1",
                "vzeroupper",
                out("ymm0") _,
                out("ymm1") _,
                out("ymm2") _,
                out("ymm3") _,
                out("ymm4") _,
                out("ymm5") _,
                options(nostack),
            );
        }
    } else {
        unsafe {
            std::arch::asm!(
                "pcmpeqd xmm0, xmm0",
                "movdqa xmm1, xmm0",
                "movdqa xmm2, xmm0",
                "movdqa xmm3, xmm0",
                "movdqa xmm4, xmm0",
                "movdqa xmm5, xmm0",
                out("xmm0") _,
                out("xmm1") _,
                out("xmm2") _,
                out("xmm3") _,
                out("xmm4") _,
                out("xmm5") _,
                options(nostack),
            );
        }
    }
}

/// Where record `entry` keeps pointer `kind` (0, 1) of queue slot `slot`
/// (5 to 7).
extern "C" fn track_cell(entry: usize, slot: usize, kind: usize) -> *const AtomicU64 {
    #[cfg(test)]
    maybe_clobber_simd_for_test();
    let at = ((slot - BUILT) * 2 + kind).min(5);
    let hash = hash_track_key(entry);
    let tls_idx = (hash as usize) & (TRACK_TLS_SLOTS - 1);
    if let Some(cells) = TRACK_CACHE.with(|cache| {
        let (k, ptr) = cache[tls_idx].get();
        if k == entry { ptr } else { None }
    }) {
        return &cells[at];
    }
    let shard = &TRACK[(hash as usize) & (SHARDS - 1)].0;
    let cells = if let Some(&cells) = shard.read().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|map| map.get(&entry)) {
        cells
    } else {
        let mut map = shard.write().unwrap_or_else(|e| e.into_inner());
        *map.get_or_insert_with(Default::default)
            .entry(entry)
            .or_insert_with(|| Box::leak(Box::new([const { AtomicU64::new(0) }; 6])))
    };
    TRACK_CACHE.with(|cache| cache[tls_idx].set((entry, Some(cells))));
    &cells[at]
}

/// After the title cleared a record it just allocated (`entry`).
fn track_made(entry: usize, _: usize) {
    let shard = &TRACK[(hash_track_key(entry) as usize) & (SHARDS - 1)].0;
    if let Some(cells) = shard.read().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|map| map.get(&entry)) {
        for cell in cells.iter() {
            cell.store(0, Ordering::Relaxed);
        }
    }
}

/// A view as the title keeps it (`rage_tex_view`): the texture at +8, the
/// range of its last transition at +0x12, its descriptor at +0x18.
#[repr(C, align(16))]
struct View([u8; 32]);

/// An added thread's views of the shadow maps' depth targets, by the row,
/// the thread and the target.
static SHADOW_VIEWS: [Shard<ShadowViewKey, usize>; SHARDS] = [const { Shard::new() }; SHARDS];

/// The view of target `index` of the row at `row` for the thread whose
/// index byte is `scaled / 16`. The title's five views of a target differ
/// in nothing but the range each thread writes before it uses its own
/// (they have one descriptor), and a use begins and ends within one call
/// on one thread: an added thread's is a copy of the first thread's, taken
/// again at every use so that it follows the title's making the views anew.
extern "C" fn shadow_view(row: usize, scaled: usize, index: usize) -> usize {
    #[cfg(test)]
    maybe_clobber_simd_for_test();
    let key: ShadowViewKey = (row, scaled >> 4, index);
    let hash = hash_view_key(key);
    let tls_idx = (hash as usize) & (VIEW_TLS_SLOTS - 1);
    let cached = VIEW_CACHE.with(|cache| {
        let (k, ptr) = cache[tls_idx].get();
        (ptr != 0 && k == key).then_some(ptr)
    });
    let view = cached.unwrap_or_else(|| {
        let shard = &SHADOW_VIEWS[(hash as usize) & (SHARDS - 1)].0;
        let known = shard.read().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|map| map.get(&key).copied());
        let ptr = known.unwrap_or_else(|| {
            let mut map = shard.write().unwrap_or_else(|e| e.into_inner());
            *map.get_or_insert_with(Default::default)
                .entry(key)
                .or_insert_with(|| Box::leak(Box::new(View([0; 32]))) as *mut View as usize)
        });
        VIEW_CACHE.with(|cache| cache[tls_idx].set((key, ptr)));
        ptr
    });
    // Always re-read the current source pointer and refresh all 32 bytes,
    // whether `view` came from `VIEW_CACHE` or the sharded map.
    unsafe {
        let first = *((*(row as *const usize) + index * 8) as *const usize);
        std::ptr::copy_nonoverlapping(first as *const u8, view as *mut u8, 32);
    }
    view
}

unsafe extern "C" {
    fn larp_shadow_view_r12();
    fn larp_shadow_view_r15();
    fn larp_track_load_first();
    fn larp_track_store_first();
    fn larp_track_clear_second();
    fn larp_track_load_second();
    fn larp_track_store_second();
    fn larp_track_clear_first();
}

// One routine for each of the six instructions (`track_slots`), called in
// its place: the instruction itself for a slot below five, else the same
// on the cell `track_cell` gives. `larp_track_cell` and `larp_shadow_view`
// take their three arguments on the stack, return the Rust pointer in rax,
// and preserve RFLAGS, every other GPR, and full YMM0-15 (with runtime
// CPU/OS AVX gating and SSE fallback). All six tracking wrappers preserve
// incoming RAX and RFLAGS on both fast and slow paths, and every routine
// declares valid Win64 SEH unwind info.
macro_rules! save_all_trampoline {
    ($name:literal, $callee:literal) => {
        concat!(
            "
    .globl ", $name, "
    .def ", $name, "; .scl 2; .type 32; .endef
    .seh_proc ", $name, "
", $name, ":
    push rbp
    .seh_pushreg rbp
    mov rbp, rsp
    .seh_setframe rbp, 0
    .seh_endprologue
    pushfq
    sub rsp, 56
    mov [rbp - 16], rcx
    mov [rbp - 24], rdx
    mov [rbp - 32], r8
    mov [rbp - 40], r9
    mov [rbp - 48], r10
    mov [rbp - 56], r11
    sub rsp, 0x240
    and rsp, -32
    movzx eax, byte ptr [rip + {avx_state}]
    cmp al, 2
    je 2f
    cmp al, 1
    je 3f
    mov [rsp], rbx
    mov eax, 1
    cpuid
    mov rbx, [rsp]
    and ecx, 0x18000000
    cmp ecx, 0x18000000
    jne 1f
    xor ecx, ecx
    xgetbv
    and eax, 6
    cmp eax, 6
    jne 1f
    mov byte ptr [rip + {avx_state}], 2
    jmp 2f
1:
    mov byte ptr [rip + {avx_state}], 1
    jmp 3f
2:
    mov byte ptr [rsp + 0x220], 1
    vmovups [rsp + 0x20],  ymm0
    vmovups [rsp + 0x40],  ymm1
    vmovups [rsp + 0x60],  ymm2
    vmovups [rsp + 0x80],  ymm3
    vmovups [rsp + 0xA0],  ymm4
    vmovups [rsp + 0xC0],  ymm5
    vmovups [rsp + 0xE0],  ymm6
    vmovups [rsp + 0x100], ymm7
    vmovups [rsp + 0x120], ymm8
    vmovups [rsp + 0x140], ymm9
    vmovups [rsp + 0x160], ymm10
    vmovups [rsp + 0x180], ymm11
    vmovups [rsp + 0x1A0], ymm12
    vmovups [rsp + 0x1C0], ymm13
    vmovups [rsp + 0x1E0], ymm14
    vmovups [rsp + 0x200], ymm15
    vzeroupper
    jmp 4f
3:
    mov byte ptr [rsp + 0x220], 0
    movups [rsp + 0x20],  xmm0
    movups [rsp + 0x30],  xmm1
    movups [rsp + 0x40],  xmm2
    movups [rsp + 0x50],  xmm3
    movups [rsp + 0x60],  xmm4
    movups [rsp + 0x70],  xmm5
    movups [rsp + 0x80],  xmm6
    movups [rsp + 0x90],  xmm7
    movups [rsp + 0xA0],  xmm8
    movups [rsp + 0xB0],  xmm9
    movups [rsp + 0xC0],  xmm10
    movups [rsp + 0xD0],  xmm11
    movups [rsp + 0xE0],  xmm12
    movups [rsp + 0xF0],  xmm13
    movups [rsp + 0x100], xmm14
    movups [rsp + 0x110], xmm15
4:
    mov rcx, [rbp + 32]
    mov rdx, [rbp + 24]
    mov r8,  [rbp + 16]
    cld
    call ", $callee, "
    cmp byte ptr [rsp + 0x220], 0
    je 5f
    vmovups ymm0,  [rsp + 0x20]
    vmovups ymm1,  [rsp + 0x40]
    vmovups ymm2,  [rsp + 0x60]
    vmovups ymm3,  [rsp + 0x80]
    vmovups ymm4,  [rsp + 0xA0]
    vmovups ymm5,  [rsp + 0xC0]
    vmovups ymm6,  [rsp + 0xE0]
    vmovups ymm7,  [rsp + 0x100]
    vmovups ymm8,  [rsp + 0x120]
    vmovups ymm9,  [rsp + 0x140]
    vmovups ymm10, [rsp + 0x160]
    vmovups ymm11, [rsp + 0x180]
    vmovups ymm12, [rsp + 0x1A0]
    vmovups ymm13, [rsp + 0x1C0]
    vmovups ymm14, [rsp + 0x1E0]
    vmovups ymm15, [rsp + 0x200]
    jmp 6f
5:
    movups xmm0,  [rsp + 0x20]
    movups xmm1,  [rsp + 0x30]
    movups xmm2,  [rsp + 0x40]
    movups xmm3,  [rsp + 0x50]
    movups xmm4,  [rsp + 0x60]
    movups xmm5,  [rsp + 0x70]
    movups xmm6,  [rsp + 0x80]
    movups xmm7,  [rsp + 0x90]
    movups xmm8,  [rsp + 0xA0]
    movups xmm9,  [rsp + 0xB0]
    movups xmm10, [rsp + 0xC0]
    movups xmm11, [rsp + 0xD0]
    movups xmm12, [rsp + 0xE0]
    movups xmm13, [rsp + 0xF0]
    movups xmm14, [rsp + 0x100]
    movups xmm15, [rsp + 0x110]
6:
    mov r11, [rbp - 56]
    mov r10, [rbp - 48]
    mov r9,  [rbp - 40]
    mov r8,  [rbp - 32]
    mov rdx, [rbp - 24]
    mov rcx, [rbp - 16]
    push qword ptr [rbp - 8]
    popfq
    lea rsp, [rbp]
    pop rbp
    ret
    .seh_endproc
"
        )
    };
}

macro_rules! shadow_view_wrapper {
    ($name:literal, $slow:literal, $dst:literal) => {
        concat!(
            "
    .globl ", $name, "
    .def ", $name, "; .scl 2; .type 32; .endef
    .seh_proc ", $name, "
", $name, ":
    push rbp
    .seh_pushreg rbp
    mov rbp, rsp
    .seh_setframe rbp, 0
    .seh_endprologue
    pushfq
    cmp eax, 80
    jae 1f
    mov rax, [rax + rdx]
    mov ", $dst, ", [rax + rcx*8]
    popfq
    lea rsp, [rbp]
    pop rbp
    ret
1:
    popfq
    lea rsp, [rbp]
    pop rbp
    jmp ", $slow, "
    .seh_endproc

    .globl ", $slow, "
    .def ", $slow, "; .scl 2; .type 32; .endef
    .seh_proc ", $slow, "
", $slow, ":
    push rbp
    .seh_pushreg rbp
    mov rbp, rsp
    .seh_setframe rbp, 0
    .seh_endprologue
    pushfq
    sub rsp, 24
    mov [rsp + 16], rdx
    mov [rsp + 8],  rax
    mov [rsp],      rcx
    call larp_shadow_view
    mov ", $dst, ", rax
    push qword ptr [rbp - 8]
    popfq
    lea rsp, [rbp]
    pop rbp
    ret
    .seh_endproc
"
        )
    };
}

macro_rules! track_wrapper {
    ($name:literal, $slow:literal, $slot32:literal, $entry:literal, $slot64:literal, $kind:literal, $fast_op:literal, $slow_op:literal) => {
        concat!(
            "
    .globl ", $name, "
    .def ", $name, "; .scl 2; .type 32; .endef
    .seh_proc ", $name, "
", $name, ":
    push rbp
    .seh_pushreg rbp
    mov rbp, rsp
    .seh_setframe rbp, 0
    .seh_endprologue
    pushfq
    cmp ", $slot32, ", 5
    jae 1f
    ", $fast_op, "
    popfq
    lea rsp, [rbp]
    pop rbp
    ret
1:
    popfq
    lea rsp, [rbp]
    pop rbp
    jmp ", $slow, "
    .seh_endproc

    .globl ", $slow, "
    .def ", $slow, "; .scl 2; .type 32; .endef
    .seh_proc ", $slow, "
", $slow, ":
    push rbp
    .seh_pushreg rbp
    mov rbp, rsp
    .seh_setframe rbp, 0
    .seh_endprologue
    pushfq
    sub rsp, 40
    mov [rbp - 16], rax
    mov [rsp + 16], ", $entry, "
    mov [rsp + 8],  ", $slot64, "
    mov qword ptr [rsp], ", $kind, "
    call larp_track_cell
    ", $slow_op, "
    mov rax, [rbp - 16]
    push qword ptr [rbp - 8]
    popfq
    lea rsp, [rbp]
    pop rbp
    ret
    .seh_endproc
"
        )
    };
}

std::arch::global_asm!(
    concat!(
        save_all_trampoline!("larp_track_cell", "{cell}"),
        save_all_trampoline!("larp_shadow_view", "{view}"),
        shadow_view_wrapper!("larp_shadow_view_r12", "larp_shadow_view_r12_slow", "r12"),
        shadow_view_wrapper!("larp_shadow_view_r15", "larp_shadow_view_r15_slow", "r15"),
        track_wrapper!(
            "larp_track_load_first",
            "larp_track_load_first_slow",
            "edi",
            "r13",
            "rdi",
            "0",
            "mov r12, [r13 + rdi*8]",
            "mov r12, [rax]"
        ),
        track_wrapper!(
            "larp_track_store_first",
            "larp_track_store_first_slow",
            "edi",
            "r13",
            "rdi",
            "0",
            "mov [r13 + rdi*8], r12",
            "mov [rax], r12"
        ),
        track_wrapper!(
            "larp_track_clear_second",
            "larp_track_clear_second_slow",
            "edi",
            "r13",
            "rdi",
            "1",
            "mov qword ptr [r13 + rdi*8 + 0x28], 0",
            "mov qword ptr [rax], 0"
        ),
        track_wrapper!(
            "larp_track_load_second",
            "larp_track_load_second_slow",
            "r12d",
            "r14",
            "r12",
            "1",
            "mov rbx, [r14 + r12*8 + 0x28]",
            "mov rbx, [rax]"
        ),
        track_wrapper!(
            "larp_track_store_second",
            "larp_track_store_second_slow",
            "r12d",
            "r14",
            "r12",
            "1",
            "mov [r14 + r12*8 + 0x28], rbx",
            "mov [rax], rbx"
        ),
        track_wrapper!(
            "larp_track_clear_first",
            "larp_track_clear_first_slow",
            "r12d",
            "r14",
            "r12",
            "0",
            "mov qword ptr [r14 + r12*8], 0",
            "mov qword ptr [rax], 0"
        ),
    ),
    cell = sym track_cell,
    view = sym shadow_view,
    avx_state = sym AVX_STATE,
);

/// `frame_run_render_phases` as it was.
static RUN_PHASES: AtomicUsize = AtomicUsize::new(0);

/// In place of `frame_run_render_phases(list)`, whose first call makes the
/// recording threads: before that call, the added threads' elements of the
/// arrays marked so become copies of the build's last one (which no thread
/// has had for its own yet), their wait semaphores are made, and the
/// setters start to run for them too.
extern "system" fn run_phases(list: usize, b: usize, c: usize, d: usize) -> u64 {
    static FIRST: std::sync::Once = std::sync::Once::new();
    FIRST.call_once(|| {
        let Some(live) = LIVE.get() else { return };
        let s = live.table;
        for (i, t) in s.tables.iter().enumerate() {
            if t.fill == Fill::Copy {
                // SAFETY: elements of an array of ours, `stride` long each;
                // no thread has an added element's index yet.
                live.added_elements(i, |element, last| unsafe {
                    std::ptr::copy_nonoverlapping(last as *const u8, element as *mut u8, t.stride);
                    for &at in t.fix {
                        let pointer = (element + at) as *mut usize;
                        if let Some(inside) = pointer.read().checked_sub(last).filter(|&inside| inside < t.stride) {
                            pointer.write(element + inside);
                        }
                    }
                });
            }
        }
        // SAFETY: the title's own maker of these semaphores, on its render
        // thread; the table of handles is ours, 16 long.
        let create: extern "system" fn(u32) -> usize = unsafe { std::mem::transmute(live.base + s.semaphore_create) };
        live.added_elements(s.wait_semaphores, |element, _| unsafe { (element as *mut usize).write(create(0)) });
        larp_loader::replay_for(live.added);
    });
    // SAFETY: the address the detour stored, of the function's moved start.
    let original: extern "system" fn(usize, usize, usize, usize) -> u64 = unsafe { std::mem::transmute(RUN_PHASES.load(Ordering::Acquire)) };
    original(list, b, c, d)
}

/// The function of `reset` as it was.
static RESET: AtomicUsize = AtomicUsize::new(0);

/// In place of the function that sets every element of an array to -1: the
/// function, then the same for the added threads' elements.
extern "system" fn reset(a: usize, b: usize, c: usize, d: usize) -> u64 {
    // SAFETY: the address the detour stored, of the function's moved start.
    let original: extern "system" fn(usize, usize, usize, usize) -> u64 = unsafe { std::mem::transmute(RESET.load(Ordering::Acquire)) };
    let result = original(a, b, c, d);
    if let Some(live) = LIVE.get() {
        let i = live.table.reset.1;
        let stride = live.table.tables[i].stride;
        // SAFETY: elements of an array of ours.
        live.added_elements(i, |element, _| unsafe { std::ptr::write_bytes(element as *mut u8, 0xFF, stride) });
    }
    result
}

/// After call `k` of `built`, whose rcx was `first`: the same for each
/// added thread's element, which lies as far behind the build's last as
/// its index says.
fn built(first: usize, k: usize) {
    let Some(live) = LIVE.get() else { return };
    let built = &live.table.built[k];
    let (count, _) = elements(built.by, 0);
    let rel = i32::from_le_bytes([built.call.bytes[1], built.call.bytes[2], built.call.bytes[3], built.call.bytes[4]]);
    let callee = (live.base + built.call.rva + 5).wrapping_add_signed(rel as isize);
    for &row in built.rows {
        let last = first.wrapping_add_signed(row);
        for (k, &index) in live.added.iter().enumerate() {
            let added = match built.into {
                Some(table) => live.homes[table] + element(built.by, k, index) * built.stride,
                None => last + (element(built.by, k, index) - (count - 1)) * built.stride,
            };
            // SAFETY: an element of an array of ours, or of an object the
            // title allocated as long as `grown` says; the function is the
            // one the title's call names, which takes the element only.
            unsafe {
                match built.act {
                    Act::Call => {
                        let call: extern "system" fn(usize) -> usize = std::mem::transmute(callee);
                        call(added);
                    }
                    Act::Copy => std::ptr::copy_nonoverlapping(last as *const u8, added as *mut u8, built.stride),
                }
            }
        }
    }
}

/// The functions that make and that refresh the slots' viewports, as they
/// were.
static VIEWPORTS_CREATE: AtomicUsize = AtomicUsize::new(0);
static VIEWPORTS_REFRESH: AtomicUsize = AtomicUsize::new(0);

/// The added threads' viewports of the table of seven: allocated if the
/// build's last is and they are not, and its bytes.
fn slot_viewports() {
    let Some(live) = LIVE.get() else { return };
    let v = &live.table.slot_viewports;
    let table = live.homes[v.table] as *mut usize;
    // SAFETY: the table of ours, as long as the highest index needs; the
    // title's allocator, on a thread of the title's.
    unsafe {
        let last = table.add(BUILT + 1).read();
        if last == 0 {
            return;
        }
        let allocate: extern "system" fn(usize) -> usize = std::mem::transmute(live.base + v.allocate);
        for &index in live.added {
            // A thread's slot, and the one after it.
            for entry in [index as usize + 1, index as usize + 2] {
                let mut viewport = table.add(entry).read();
                if viewport == 0 {
                    viewport = allocate(v.size);
                    if viewport == 0 {
                        continue;
                    }
                }
                std::ptr::copy_nonoverlapping(last as *const u8, viewport as *mut u8, v.size);
                table.add(entry).write(viewport);
            }
        }
    }
}

extern "system" fn viewports_create(a: usize, b: usize, c: usize, d: usize) -> u64 {
    // SAFETY: the address the detour stored, of the function's moved start.
    let original: extern "system" fn(usize, usize, usize, usize) -> u64 = unsafe { std::mem::transmute(VIEWPORTS_CREATE.load(Ordering::Acquire)) };
    let result = original(a, b, c, d);
    slot_viewports();
    result
}

extern "system" fn viewports_refresh(a: usize, b: usize, c: usize, d: usize) -> u64 {
    // SAFETY: the address the detour stored, of the function's moved start.
    let original: extern "system" fn(usize, usize, usize, usize) -> u64 = unsafe { std::mem::transmute(VIEWPORTS_REFRESH.load(Ordering::Acquire)) };
    let result = original(a, b, c, d);
    slot_viewports();
    result
}

/// The particle manager's three arrays at its end: (offset, bytes, fill).
fn particle_arrays(s: &Subrender) -> ([(usize, usize, u8); 3], usize) {
    let all = *s.added.iter().max().unwrap_or(&0) as usize + 1;
    let mut at = s.particles.size;
    let arrays = s.particles.arrays.map(|(_, stride, fill)| {
        let array = (at, all * stride, fill);
        at += (all * stride).next_multiple_of(8);
        array
    });
    (arrays, at.next_multiple_of(16))
}

/// The particle manager's constructor as it was.
static PARTICLES: AtomicUsize = AtomicUsize::new(0);

/// In place of the particle manager's constructor: the constructor, then
/// the arrays at the object's end filled as it fills the build's.
extern "system" fn particles(this: usize, b: usize, c: usize, d: usize) -> usize {
    // SAFETY: the address the detour stored, of the function's moved start.
    let original: extern "system" fn(usize, usize, usize, usize) -> usize = unsafe { std::mem::transmute(PARTICLES.load(Ordering::Acquire)) };
    let result = original(this, b, c, d);
    if let Some(live) = LIVE.get() {
        for (at, bytes, fill) in particle_arrays(live.table).0 {
            // SAFETY: the object is allocated as long as these arrays need.
            unsafe { std::ptr::write_bytes((this + at) as *mut u8, fill, bytes) };
        }
    }
    result
}

/// The async queue's length with an event for every slot.
fn async_queue_size(s: &Subrender) -> usize {
    (s.async_queue.events_at + (*s.added.iter().max().unwrap_or(&0) as usize + 2) * 8).next_multiple_of(16)
}

/// In place of the call of the async queue's constructor: the call, then
/// an event for every slot behind the build's six.
extern "system" fn async_queue(this: usize, b: usize, c: usize, d: usize) -> usize {
    let Some(live) = LIVE.get() else { return 0 };
    let q = &live.table.async_queue;
    let rel = i32::from_le_bytes([q.construct.bytes[1], q.construct.bytes[2], q.construct.bytes[3], q.construct.bytes[4]]);
    let target = (live.base + q.construct.rva + 5).wrapping_add_signed(rel as isize);
    // SAFETY: the constructor the title's call names, and its own maker of
    // these events; the object is allocated as long as the events need.
    unsafe {
        let constructor: extern "system" fn(usize, usize, usize, usize) -> usize = std::mem::transmute(target);
        let result = constructor(this, b, c, d);
        let create: extern "system" fn() -> usize = std::mem::transmute(live.base + q.event_create);
        for slot in BUILT + 1..(async_queue_size(live.table) - q.events_at) / 8 {
            ((this + q.events_at + slot * 8) as *mut usize).write(create());
        }
        result
    }
}

/// `mov byte [rax + flag], 1` as the title has it, then the index byte:
/// the thread's number (sil) for the build's five, an added one's from
/// `added`, which are consecutive.
fn index_store_stub(s: &Subrender) -> Vec<u8> {
    let mut stub = s.index_store.old.to_vec();
    stub.extend([0x40, 0x80, 0xFE, BUILT as u8, 0x72, 0x04]); // cmp sil, 5; jb +4
    stub.extend([0x40, 0x80, 0xC6, s.added[0] - BUILT as u8]); // add sil, first - 5
    stub.extend([0x40, 0x88, 0xB0]); // mov [rax + index], sil
    stub.extend((s.index_at as u32).to_le_bytes());
    stub.push(0xC3);
    stub
}

/// `movzx r10d, byte [rax + index]` as the title has it, then the
/// thread's number from an added thread's index byte.
fn tag_stub(s: &Subrender) -> Vec<u8> {
    let mut stub = s.tag_index.old.to_vec();
    stub.extend([0x41, 0x80, 0xFA, s.added[0], 0x72, 0x04]); // cmp r10b, first; jb +4
    stub.extend([0x41, 0x83, 0xEA, s.added[0] - BUILT as u8]); // sub r10d, first - 5
    stub.push(0xC3);
    stub
}

/// Adaptive default recording-thread count for `logical_threads`, capped at
/// `most` and never going below the title's stock `BUILT` count.
fn default_workers(logical_threads: usize, most: usize) -> usize {
    (logical_threads / 2).clamp(2, 8).max(BUILT).min(most.max(BUILT))
}

/// Resolves the target recording-thread count when it exceeds the title's
/// stock `BUILT` count, honoring explicit `LARP_SUBRENDER_WORKERS` overrides
/// and otherwise applying [`default_workers`].
fn resolve_workers(logical_threads: usize, most: usize, env_override: Option<&str>) -> Option<usize> {
    let Some(text) = env_override else {
        let target = default_workers(logical_threads, most);
        return (target > BUILT).then_some(target);
    };
    match text.trim().parse::<usize>() {
        Ok(n) if n == BUILT => None,
        Ok(n) if (BUILT + 1..=most).contains(&n) => Some(n),
        _ => {
            tracing::warn!("recording threads: LARP_SUBRENDER_WORKERS={text} is not {BUILT} to {most}; the title keeps its {BUILT}");
            None
        }
    }
}

/// The recording threads to run, if more than the build's: what
/// `LARP_SUBRENDER_WORKERS` asks for, else [`default_workers`].
fn asked(most: usize) -> Option<usize> {
    let logical_threads = std::thread::available_parallelism().map(usize::from).unwrap_or(BUILT);
    let env_override = std::env::var("LARP_SUBRENDER_WORKERS").ok();
    resolve_workers(logical_threads, most, env_override.as_deref())
}

/// Gives the title in the image at `base` the recording threads
/// [`asked`] says, if it is a build we have the table
/// for. Call before any other hook is placed (a detour's moved
/// instructions would keep an address this aims elsewhere) and before the
/// title runs.
pub fn recording_threads(blake3_hex: &str, base: usize) {
    let Some(s) = larp_game::hooks::hooks(blake3_hex).and_then(|h| h.subrender) else {
        tracing::warn!("hook: none for this build (recording threads); the title keeps its {BUILT}");
        return;
    };
    // Eight at most: a recording thread's context takes a bit of a byte.
    let Some(threads) = asked((BUILT + s.added.len().min(larp_loader::MAX_ADDED)).min(8)) else { return };
    let added = &s.added[..threads - BUILT];
    let Some(tls) = larp_loader::title_tls_index() else {
        tracing::warn!("recording threads: the title's TLS index is not known; the title keeps its {BUILT}");
        return;
    };
    let highest = *s.added.iter().max().unwrap_or(&0);

    // 1. The arrays.
    let moved: Vec<larp_loader::Moved> = s
        .tables
        .iter()
        .map(|t| larp_loader::Moved { rva: t.rva as u32, len: t.len as u32, room: room(t, highest) as u32, sites: t.sites, extra: t.extra, fields: t.fields })
        .collect();
    // SAFETY: the table is for this exact image (its hash), mapped at
    // `base`; no title code has run and no hook is placed.
    let homes = match unsafe { larp_loader::move_data(base, &moved) } {
        Ok(homes) => homes,
        Err(e) => {
            tracing::warn!("recording threads: the title's arrays not moved: {e}; the title keeps its {BUILT}");
            return;
        }
    };
    let sites: u32 = s.tables.iter().map(|t| t.sites).sum();
    tracing::debug!("hook: recording threads: {} arrays moved, {sites} instructions aimed at them", s.tables.len());
    let live = LIVE.get_or_init(|| Live { table: s, base, homes, added });
    for (i, t) in s.tables.iter().enumerate() {
        if t.fill == Fill::Ones {
            // SAFETY: elements of an array of ours.
            live.added_elements(i, |element, _| unsafe { std::ptr::write_bytes(element as *mut u8, 0xFF, t.stride) });
        }
    }

    // Cache CPU + OS XSAVE AVX support before patching in any trampoline.
    init_avx_state();

    match place(s, base, tls, threads) {
        Ok(replayed) => tracing::info!(
            "recording threads: {threads} (index bytes {added:?} for the added ones), {replayed} setters reach each; async compute off"
        ),
        Err(e) => tracing::warn!("recording threads: {e}; the title keeps its {BUILT}"),
    }
}

/// Steps 3 to 5, the count last: with any of them missing the title keeps
/// its five threads.
fn place(s: &'static Subrender, base: usize, tls: u32, threads: usize) -> Result<usize, String> {
    // SAFETY (every call below): the table is for this exact image (its
    // hash), mapped at `base`; each patch compares the bytes it replaces,
    // each detour decodes the function it is placed in, and no title code
    // runs yet.
    let patch = |what: &str, rva: usize, old: &[u8], new: &[u8]| unsafe {
        larp_loader::patch(base + rva, old, new).map_err(|e| format!("{what} at title+{rva:#x} not patched: {e}"))
    };
    let ends = |starts: &[usize]| -> Result<Vec<(usize, usize)>, String> {
        let rvas: Vec<u32> = starts.iter().map(|&f| f as u32).collect();
        unsafe { larp_loader::function_ends(base, &rvas) }
            .iter()
            .zip(starts)
            .map(|(end, &start)| end.map(|end| (base + start, base + end as usize)).ok_or(format!("title+{start:#x} is no function of the image")))
            .collect()
    };
    let detour = |what: &str, rva: usize, hook: usize, original: &AtomicUsize| -> Result<(), String> {
        let (start, end) = ends(&[rva])?[0];
        unsafe { larp_loader::detour_found(start, end, hook, original) }.map_err(|e| format!("{what} at title+{rva:#x} not placed: {e}"))
    };
    let with_last = |site: &larp_game::subrender::Site, last: &[u8]| -> Vec<u8> {
        let mut new = site.old.to_vec();
        let at = new.len() - last.len();
        new[at..].copy_from_slice(last);
        new
    };

    // 3. The setters.
    larp_loader::replay_bytes(tls, s.flag_at, s.index_at);
    let dirty = LIVE.get().map_or(0, |live| live.homes[s.dirty_words]);
    larp_loader::replay_dirty(std::array::from_fn(|row| dirty + s.tables[s.dirty_words].rows[row]));
    let starts: Vec<usize> = s.replay.iter().map(|&(start, _)| start).collect();
    let functions: Vec<(usize, usize, u32)> = ends(&starts)?.iter().zip(s.replay).map(|(&(start, end), &(_, dirty))| (start, end, dirty)).collect();
    let failed = unsafe { larp_loader::replay_install(&functions) };
    if let Some((at, e)) = failed.first() {
        return Err(format!("{} of {} setters not detoured, the first at {at:#x}: {e}", failed.len(), s.replay.len()));
    }

    // 5. Arrays inside objects, and elements the title constructs.
    let p = &s.particles;
    let (arrays, size) = particle_arrays(s);
    patch("the particle manager's size", p.alloc.rva, p.alloc.old, &with_last(&p.alloc, &(size as u32).to_le_bytes()))?;
    patch("the particle manager's size", p.free.rva, p.free.old, &with_last(&p.free, &(size as u32).to_le_bytes()))?;
    detour("the particle manager's constructor", p.constructor, particles as *const () as usize, &PARTICLES)?;
    for &(rva, array) in p.uses {
        patch("a particle array's offset", rva, &(p.arrays[array].0 as u32).to_le_bytes(), &(arrays[array].0 as u32).to_le_bytes())?;
    }
    let q = &s.async_queue;
    let size = (async_queue_size(s) as u32).to_le_bytes();
    patch("the async queue's size", q.alloc.rva, q.alloc.old, &with_last(&q.alloc, &size))?;
    patch("the async queue's size", q.free.rva, q.free.old, &with_last(&q.free, &size))?;
    unsafe { larp_loader::call_site(base + q.construct.rva, &q.construct.bytes, async_queue as *const () as usize) }
        .map_err(|e| format!("the async queue's constructor call not replaced: {e}"))?;
    for (k, b) in s.built.iter().enumerate() {
        unsafe { larp_loader::call_after(base + b.call.rva, &b.call.bytes, built, k) }
            .map_err(|e| format!("the call at title+{:#x} not replaced: {e}", b.call.rva))?;
    }
    for (site, size) in s.grown {
        patch("an object's size", site.rva, site.old, &with_last(site, &size.to_le_bytes()))?;
    }
    detour("the slot viewports' maker", s.slot_viewports.create, viewports_create as *const () as usize, &VIEWPORTS_CREATE)?;
    detour("the slot viewports' refresh", s.slot_viewports.refresh, viewports_refresh as *const () as usize, &VIEWPORTS_REFRESH)?;
    detour("the reset of an array", s.reset.0, reset as *const () as usize, &RESET)?;

    // 4. Counted or encoded by thread.
    unsafe { larp_loader::call_stub(base + s.tag_index.rva, s.tag_index.old, &tag_stub(s)) }
        .map_err(|e| format!("the waiter's tag at title+{:#x} not patched: {e}", s.tag_index.rva))?;
    unsafe { larp_loader::call_stub(base + s.index_store.rva, s.index_store.old, &index_store_stub(s)) }
        .map_err(|e| format!("the index byte's store at title+{:#x} not patched: {e}", s.index_store.rva))?;
    // Every rank the table of ours has an entry for; the title fills as
    // many as it has threads and the rest stay 0, which is what a rank
    // without an entry gets.
    for bound in &s.rank_bounds {
        patch("a rank bound", bound.rva, bound.old, &with_last(bound, &[(BUILT + s.added.len() - 1) as u8]))?;
    }
    let routines: [unsafe extern "C" fn(); 6] = [
        larp_track_load_first,
        larp_track_store_first,
        larp_track_clear_second,
        larp_track_load_second,
        larp_track_store_second,
        larp_track_clear_first,
    ];
    for (site, routine) in s.track_slots.iter().zip(routines) {
        // `jmp [rip]` and the routine's address: the title's call of the
        // stub goes on into the routine, which returns to the title.
        let mut stub = vec![0xFF, 0x25, 0, 0, 0, 0];
        stub.extend((routine as usize as u64).to_le_bytes());
        unsafe { larp_loader::call_stub(base + site.rva, site.old, &stub) }
            .map_err(|e| format!("a state record's slot at title+{:#x} not patched: {e}", site.rva))?;
    }
    let views: [unsafe extern "C" fn(); 2] = [larp_shadow_view_r12, larp_shadow_view_r15];
    for (site, routine) in s.shadow_views.iter().zip(views) {
        let mut stub = vec![0xFF, 0x25, 0, 0, 0, 0];
        stub.extend((routine as usize as u64).to_le_bytes());
        unsafe { larp_loader::call_stub(base + site.rva, site.old, &stub) }
            .map_err(|e| format!("a shadow map's view at title+{:#x} not patched: {e}", site.rva))?;
    }
    unsafe { larp_loader::call_after(base + s.track_made.rva, &s.track_made.bytes, track_made, 0) }
        .map_err(|e| format!("the state record's clearing at title+{:#x} not replaced: {e}", s.track_made.rva))?;
    patch("the contexts' slot mask", s.context_slots.rva, s.context_slots.old, &with_last(&s.context_slots, &[((1u32 << threads) - 1) as u8]))?;
    detour("frame_run_render_phases", s.run_phases, run_phases as *const () as usize, &RUN_PHASES)?;
    patch("async compute's switch", s.async_compute.rva, s.async_compute.old, &with_last(&s.async_compute, &[0]))?;
    patch("the count", s.count.rva, s.count.old, &with_last(&s.count, &(threads as u32).to_le_bytes()))?;
    Ok(s.replay.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Arithmetic status flags mask: CF (0) | PF (2) | AF (4) | ZF (6) | SF (7) | OF (11).
    const STATUS_FLAGS_MASK: u64 = 0x08D5;
    const DF_FLAG: u64 = 0x0400;
    const STATUS_AND_DF_MASK: u64 = STATUS_FLAGS_MASK | DF_FLAG;

    static TRAMPOLINE_LOCK: Mutex<()> = Mutex::new(());

    struct TrampolineTestGuard {
        _lock: std::sync::MutexGuard<'static, ()>,
        prev_avx: u8,
    }

    impl TrampolineTestGuard {
        fn enter(avx_state: u8, clobber_simd: bool) -> Self {
            let lock = TRAMPOLINE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let prev_avx = AVX_STATE.swap(avx_state, Ordering::SeqCst);
            TEST_CLOBBER_SIMD.store(clobber_simd, Ordering::SeqCst);
            Self { _lock: lock, prev_avx }
        }
    }

    impl Drop for TrampolineTestGuard {
        fn drop(&mut self) {
            TEST_CLOBBER_SIMD.store(false, Ordering::SeqCst);
            AVX_STATE.store(self.prev_avx, Ordering::SeqCst);
        }
    }

    #[repr(C, align(32))]
    #[derive(Clone)]
    struct RegsSnapshot {
        ymm: [[u8; 32]; 16], // +0x000..0x200
        rax: u64,            // +0x200
        rbx: u64,            // +0x208
        rcx: u64,            // +0x210
        rdx: u64,            // +0x218
        rsi: u64,            // +0x220
        rdi: u64,            // +0x228
        r8: u64,             // +0x230
        r9: u64,             // +0x238
        r10: u64,            // +0x240
        r11: u64,            // +0x248
        r12: u64,            // +0x250
        r13: u64,            // +0x258
        r14: u64,            // +0x260
        r15: u64,            // +0x268
        rflags: u64,         // +0x270
    }

    #[repr(C)]
    struct CallSpec {
        target: usize,
        arg1: usize,
        arg2: usize,
        arg3: usize,
        push_args: u64,
        use_avx: u64,
    }

    unsafe extern "C" {
        fn larp_track_cell();
        fn larp_shadow_view();
        fn larp_shadow_view_r12_slow();
        fn larp_shadow_view_r15_slow();
        fn larp_track_load_first_slow();
        fn larp_track_store_first_slow();
        fn larp_track_clear_second_slow();
        fn larp_track_load_second_slow();
        fn larp_track_store_second_slow();
        fn larp_track_clear_first_slow();
        fn larp_test_invoke_with_canaries(
            spec: *const CallSpec,
            in_regs: *const RegsSnapshot,
            out_regs: *mut RegsSnapshot,
        );
    }

    std::arch::global_asm!(
        "
        .globl larp_test_invoke_with_canaries
        .def larp_test_invoke_with_canaries; .scl 2; .type 32; .endef
        .seh_proc larp_test_invoke_with_canaries
    larp_test_invoke_with_canaries:
        push rbp
        .seh_pushreg rbp
        push rbx
        .seh_pushreg rbx
        push rsi
        .seh_pushreg rsi
        push rdi
        .seh_pushreg rdi
        push r12
        .seh_pushreg r12
        push r13
        .seh_pushreg r13
        push r14
        .seh_pushreg r14
        push r15
        .seh_pushreg r15
        sub rsp, 0xE0
        .seh_stackalloc 0xE0
        lea rbp, [rsp + 0xE0]
        .seh_setframe rbp, 0xE0
        .seh_endprologue
        // Save caller Win64 non-volatile XMM6..15 at [rbp - 0xA0 .. rbp - 0x10]
        movups [rbp - 0x10], xmm6
        movups [rbp - 0x20], xmm7
        movups [rbp - 0x30], xmm8
        movups [rbp - 0x40], xmm9
        movups [rbp - 0x50], xmm10
        movups [rbp - 0x60], xmm11
        movups [rbp - 0x70], xmm12
        movups [rbp - 0x80], xmm13
        movups [rbp - 0x90], xmm14
        movups [rbp - 0xA0], xmm15
        // Save call metadata in fixed rbp slots
        mov [rbp - 0xA8], r8
        mov rax, [rcx + 0]
        mov [rbp - 0xB0], rax
        mov rax, [rcx + 32]
        mov [rbp - 0xB8], rax
        mov rax, [rcx + 40]
        mov [rbp - 0xC0], rax
        // Push 3 stack args if invoking inner trampoline directly
        cmp qword ptr [rbp - 0xB8], 0
        je 1f
        push qword ptr [rcx + 8]
        push qword ptr [rcx + 16]
        push qword ptr [rcx + 24]
    1:
        // Load SIMD canaries from in_regs (rdx)
        cmp qword ptr [rbp - 0xC0], 0
        je 2f
        vmovups ymm0,  [rdx + 0x00]
        vmovups ymm1,  [rdx + 0x20]
        vmovups ymm2,  [rdx + 0x40]
        vmovups ymm3,  [rdx + 0x60]
        vmovups ymm4,  [rdx + 0x80]
        vmovups ymm5,  [rdx + 0xA0]
        vmovups ymm6,  [rdx + 0xC0]
        vmovups ymm7,  [rdx + 0xE0]
        vmovups ymm8,  [rdx + 0x100]
        vmovups ymm9,  [rdx + 0x120]
        vmovups ymm10, [rdx + 0x140]
        vmovups ymm11, [rdx + 0x160]
        vmovups ymm12, [rdx + 0x180]
        vmovups ymm13, [rdx + 0x1A0]
        vmovups ymm14, [rdx + 0x1C0]
        vmovups ymm15, [rdx + 0x1E0]
        jmp 3f
    2:
        movups xmm0,  [rdx + 0x00]
        movups xmm1,  [rdx + 0x20]
        movups xmm2,  [rdx + 0x40]
        movups xmm3,  [rdx + 0x60]
        movups xmm4,  [rdx + 0x80]
        movups xmm5,  [rdx + 0xA0]
        movups xmm6,  [rdx + 0xC0]
        movups xmm7,  [rdx + 0xE0]
        movups xmm8,  [rdx + 0x100]
        movups xmm9,  [rdx + 0x120]
        movups xmm10, [rdx + 0x140]
        movups xmm11, [rdx + 0x160]
        movups xmm12, [rdx + 0x180]
        movups xmm13, [rdx + 0x1A0]
        movups xmm14, [rdx + 0x1C0]
        movups xmm15, [rdx + 0x1E0]
    3:
        // Load desired status flags + DF into RFLAGS
        pushfq
        pop rax
        and rax, -0xCD6
        mov r9, [rdx + 0x270]
        and r9, 0xCD5
        or rax, r9
        push rax
        popfq
        // Load all GPRs from in_regs (mov does not modify RFLAGS)
        mov rax, [rdx + 0x200]
        mov rbx, [rdx + 0x208]
        mov rcx, [rdx + 0x210]
        mov rsi, [rdx + 0x220]
        mov rdi, [rdx + 0x228]
        mov r8,  [rdx + 0x230]
        mov r9,  [rdx + 0x238]
        mov r10, [rdx + 0x240]
        mov r11, [rdx + 0x248]
        mov r12, [rdx + 0x250]
        mov r13, [rdx + 0x258]
        mov r14, [rdx + 0x260]
        mov r15, [rdx + 0x268]
        mov rdx, [rdx + 0x218]
        // Call the trampoline or wrapper under test
        call qword ptr [rbp - 0xB0]
        // Capture returned RFLAGS (including DF) then clear DF before returning to Rust
        pushfq
        cld
        push rdx
        mov rdx, [rbp - 0xA8]
        mov [rdx + 0x200], rax
        mov [rdx + 0x208], rbx
        mov [rdx + 0x210], rcx
        mov [rdx + 0x220], rsi
        mov [rdx + 0x228], rdi
        mov [rdx + 0x230], r8
        mov [rdx + 0x238], r9
        mov [rdx + 0x240], r10
        mov [rdx + 0x248], r11
        mov [rdx + 0x250], r12
        mov [rdx + 0x258], r13
        mov [rdx + 0x260], r14
        mov [rdx + 0x268], r15
        pop qword ptr [rdx + 0x218]
        pop qword ptr [rdx + 0x270]
        // Capture returned SIMD registers
        cmp qword ptr [rbp - 0xC0], 0
        je 4f
        vmovups [rdx + 0x00],  ymm0
        vmovups [rdx + 0x20],  ymm1
        vmovups [rdx + 0x40],  ymm2
        vmovups [rdx + 0x60],  ymm3
        vmovups [rdx + 0x80],  ymm4
        vmovups [rdx + 0xA0],  ymm5
        vmovups [rdx + 0xC0],  ymm6
        vmovups [rdx + 0xE0],  ymm7
        vmovups [rdx + 0x100], ymm8
        vmovups [rdx + 0x120], ymm9
        vmovups [rdx + 0x140], ymm10
        vmovups [rdx + 0x160], ymm11
        vmovups [rdx + 0x180], ymm12
        vmovups [rdx + 0x1A0], ymm13
        vmovups [rdx + 0x1C0], ymm14
        vmovups [rdx + 0x1E0], ymm15
        vzeroupper
        jmp 5f
    4:
        movups [rdx + 0x00],  xmm0
        movups [rdx + 0x20],  xmm1
        movups [rdx + 0x40],  xmm2
        movups [rdx + 0x60],  xmm3
        movups [rdx + 0x80],  xmm4
        movups [rdx + 0xA0],  xmm5
        movups [rdx + 0xC0],  xmm6
        movups [rdx + 0xE0],  xmm7
        movups [rdx + 0x100], xmm8
        movups [rdx + 0x120], xmm9
        movups [rdx + 0x140], xmm10
        movups [rdx + 0x160], xmm11
        movups [rdx + 0x180], xmm12
        movups [rdx + 0x1A0], xmm13
        movups [rdx + 0x1C0], xmm14
        movups [rdx + 0x1E0], xmm15
    5:
        // Restore caller XMM6..15 and callee-saved GPRs
        movups xmm6,  [rbp - 0x10]
        movups xmm7,  [rbp - 0x20]
        movups xmm8,  [rbp - 0x30]
        movups xmm9,  [rbp - 0x40]
        movups xmm10, [rbp - 0x50]
        movups xmm11, [rbp - 0x60]
        movups xmm12, [rbp - 0x70]
        movups xmm13, [rbp - 0x80]
        movups xmm14, [rbp - 0x90]
        movups xmm15, [rbp - 0xA0]
        lea rsp, [rbp]
        pop r15
        pop r14
        pop r13
        pop r12
        pop rdi
        pop rsi
        pop rbx
        pop rbp
        ret
        .seh_endproc
        "
    );

    fn canary_regs(rflags: u64) -> RegsSnapshot {
        let mut ymm = [[0u8; 32]; 16];
        for (reg, slot) in ymm.iter_mut().enumerate() {
            for (byte, out) in slot.iter_mut().enumerate() {
                // Distinct non-zero pattern across every register and both 128-bit halves.
                let v = (((reg as u8 + 1) << 4) ^ (byte as u8).wrapping_mul(7).wrapping_add(0x13)) | 1;
                *out = v;
            }
        }
        RegsSnapshot {
            ymm,
            rax: 0x1111_2222_3333_4444,
            rbx: 0x2222_3333_4444_5555,
            rcx: 0x3333_4444_5555_6666,
            rdx: 0x4444_5555_6666_7777,
            rsi: 0x5555_6666_7777_8888,
            rdi: 0x6666_7777_8888_9999,
            r8: 0x7777_8888_9999_AAAA,
            r9: 0x8888_9999_AAAA_BBBB,
            r10: 0x9999_AAAA_BBBB_CCCC,
            r11: 0xAAAA_BBBB_CCCC_DDDD,
            r12: 0xBBBB_CCCC_DDDD_EEEE,
            r13: 0xCCCC_DDDD_EEEE_FFFF,
            r14: 0xDDDD_EEEE_FFFF_0123,
            r15: 0xEEEE_FFFF_0123_4567,
            rflags,
        }
    }

    fn zeroed_regs() -> RegsSnapshot {
        RegsSnapshot {
            ymm: [[0; 32]; 16],
            rax: 0,
            rbx: 0,
            rcx: 0,
            rdx: 0,
            rsi: 0,
            rdi: 0,
            r8: 0,
            r9: 0,
            r10: 0,
            r11: 0,
            r12: 0,
            r13: 0,
            r14: 0,
            r15: 0,
            rflags: 0,
        }
    }

    fn assert_simd_eq(expected: &RegsSnapshot, actual: &RegsSnapshot, full_ymm: bool, label: &str) {
        let len = if full_ymm { 32 } else { 16 };
        for i in 0..16 {
            assert_eq!(
                &actual.ymm[i][..len],
                &expected.ymm[i][..len],
                "{label}: ymm{i} (first {len} bytes) clobbered"
            );
        }
    }

    fn assert_non_rax_gprs_eq(expected: &RegsSnapshot, actual: &RegsSnapshot, label: &str) {
        assert_eq!(actual.rbx, expected.rbx, "{label}: rbx");
        assert_eq!(actual.rcx, expected.rcx, "{label}: rcx");
        assert_eq!(actual.rdx, expected.rdx, "{label}: rdx");
        assert_eq!(actual.rsi, expected.rsi, "{label}: rsi");
        assert_eq!(actual.rdi, expected.rdi, "{label}: rdi");
        assert_eq!(actual.r8, expected.r8, "{label}: r8");
        assert_eq!(actual.r9, expected.r9, "{label}: r9");
        assert_eq!(actual.r10, expected.r10, "{label}: r10");
        assert_eq!(actual.r11, expected.r11, "{label}: r11");
        assert_eq!(actual.r12, expected.r12, "{label}: r12");
        assert_eq!(actual.r13, expected.r13, "{label}: r13");
        assert_eq!(actual.r14, expected.r14, "{label}: r14");
        assert_eq!(actual.r15, expected.r15, "{label}: r15");
    }

    #[test]
    fn subrender_trampolines_preserve_full_ymm_gprs_flags_and_rax() {
        let has_avx = std::arch::is_x86_feature_detected!("avx");
        // Test both AVX path (when CPU/OS supports it, including lazy 0->2 init)
        // and the forced SSE fallback path (state = 1).
        let modes: &[(&str, u8, bool)] = if has_avx {
            &[("avx-lazy", 0, true), ("avx-cached", 2, true), ("sse-fallback", 1, false)]
        } else {
            &[("sse-lazy", 0, false), ("sse-fallback", 1, false)]
        };

        for &(mode_name, init_state, full_ymm) in modes {
            let _guard = TrampolineTestGuard::enter(init_state, true);
            let flags_pattern = STATUS_FLAGS_MASK; // CF|PF|AF|ZF|SF|OF all set

            // 1. Direct `larp_track_cell` (including caller DF = 1)
            let entry_key = 0x55AA_1000usize + init_state as usize;
            let expected_cell = track_cell(entry_key, 6, 1) as usize as u64;
            for &in_flags in &[flags_pattern, flags_pattern | DF_FLAG] {
                TEST_LAST_CALLEE_RFLAGS.store(u64::MAX, Ordering::SeqCst);
                let in_regs = canary_regs(in_flags);
                let mut out_regs = zeroed_regs();
                let spec = CallSpec {
                    target: larp_track_cell as *const () as usize,
                    arg1: entry_key,
                    arg2: 6,
                    arg3: 1,
                    push_args: 1,
                    use_avx: u64::from(full_ymm),
                };
                unsafe { larp_test_invoke_with_canaries(&spec, &in_regs, &mut out_regs) };
                assert_eq!(out_regs.rax, expected_cell, "{mode_name} larp_track_cell: rax must return cell ptr");
                assert_eq!(
                    TEST_LAST_CALLEE_RFLAGS.load(Ordering::SeqCst) & DF_FLAG,
                    0,
                    "{mode_name} larp_track_cell: Rust callee must see DF = 0 (cld)"
                );
                assert_eq!(
                    out_regs.rflags & STATUS_AND_DF_MASK,
                    in_flags,
                    "{mode_name} larp_track_cell: caller status flags + DF must be restored"
                );
                assert_non_rax_gprs_eq(&in_regs, &out_regs, mode_name);
                assert_simd_eq(&in_regs, &out_regs, full_ymm, &format!("{mode_name} larp_track_cell"));
            }

            // 2. Direct `larp_shadow_view` (including caller DF = 1)
            let mut src_view = [0u8; 32];
            for (i, b) in src_view.iter_mut().enumerate() {
                *b = 0xA0u8.wrapping_add(i as u8);
            }
            let view_table: [usize; 4] = [0, 0, src_view.as_ptr() as usize, 0];
            let row_storage: [usize; 1] = [view_table.as_ptr() as usize];
            let row_addr = row_storage.as_ptr() as usize;
            let expected_view = shadow_view(row_addr, 96, 2) as u64;

            for &in_flags in &[0x0041u64, 0x0041u64 | DF_FLAG] {
                TEST_LAST_CALLEE_RFLAGS.store(u64::MAX, Ordering::SeqCst);
                let in_regs = canary_regs(in_flags);
                let mut out_regs = zeroed_regs();
                let spec = CallSpec {
                    target: larp_shadow_view as *const () as usize,
                    arg1: row_addr,
                    arg2: 96,
                    arg3: 2,
                    push_args: 1,
                    use_avx: u64::from(full_ymm),
                };
                unsafe { larp_test_invoke_with_canaries(&spec, &in_regs, &mut out_regs) };
                assert_eq!(out_regs.rax, expected_view, "{mode_name} larp_shadow_view: rax must return view ptr");
                assert_eq!(
                    TEST_LAST_CALLEE_RFLAGS.load(Ordering::SeqCst) & DF_FLAG,
                    0,
                    "{mode_name} larp_shadow_view: Rust callee must see DF = 0 (cld)"
                );
                assert_eq!(
                    out_regs.rflags & STATUS_AND_DF_MASK,
                    in_flags,
                    "{mode_name} larp_shadow_view: caller status flags + DF must be restored"
                );
                assert_non_rax_gprs_eq(&in_regs, &out_regs, mode_name);
                assert_simd_eq(&in_regs, &out_regs, full_ymm, &format!("{mode_name} larp_shadow_view"));
                let copied = unsafe { std::slice::from_raw_parts(out_regs.rax as *const u8, 32) };
                assert_eq!(copied, &src_view);
            }
        }
    }

    #[test]
    fn subrender_wrappers_preserve_ymm_rax_and_flags() {
        let full_ymm = std::arch::is_x86_feature_detected!("avx");
        let _guard = TrampolineTestGuard::enter(if full_ymm { 2 } else { 1 }, true);

        // Backing record with 10 qwords (5 first_use + 5 worker_xrec) for fast-path tests
        // and distinct key address for slow-path tests.
        let mut record = [0u64; 10];
        let rec_addr = record.as_mut_ptr() as usize as u64;

        for &slot in &[2u64, 6u64] {
            let tag = if slot < 5 { "fast" } else { "slow" };
            let sentinel_first = 0xCAFE_BABE_0000_0001u64 ^ slot;
            let sentinel_second = 0xDEAD_BEEF_0000_0002u64 ^ slot;

            // store_first: [record, slot, 0] = r12
            let mut in_regs = canary_regs(STATUS_FLAGS_MASK);
            in_regs.r13 = rec_addr;
            in_regs.rdi = slot;
            in_regs.r12 = sentinel_first;
            let mut out_regs = zeroed_regs();
            let spec = CallSpec {
                target: larp_track_store_first as *const () as usize,
                arg1: 0,
                arg2: 0,
                arg3: 0,
                push_args: 0,
                use_avx: u64::from(full_ymm),
            };
            unsafe { larp_test_invoke_with_canaries(&spec, &in_regs, &mut out_regs) };
            assert_eq!(out_regs.rax, in_regs.rax, "store_first ({tag}): rax");
            assert_eq!(out_regs.rflags & STATUS_FLAGS_MASK, STATUS_FLAGS_MASK, "store_first ({tag}): flags");
            assert_non_rax_gprs_eq(&in_regs, &out_regs, &format!("store_first ({tag})"));
            assert_simd_eq(&in_regs, &out_regs, full_ymm, &format!("store_first ({tag})"));

            // load_first: r12 = [record, slot, 0]
            let mut in_regs = canary_regs(0x0881); // OF | SF | CF
            in_regs.r13 = rec_addr;
            in_regs.rdi = slot;
            in_regs.r12 = 0;
            let mut out_regs = zeroed_regs();
            let spec = CallSpec {
                target: larp_track_load_first as *const () as usize,
                arg1: 0,
                arg2: 0,
                arg3: 0,
                push_args: 0,
                use_avx: u64::from(full_ymm),
            };
            unsafe { larp_test_invoke_with_canaries(&spec, &in_regs, &mut out_regs) };
            assert_eq!(out_regs.rax, in_regs.rax, "load_first ({tag}): rax");
            assert_eq!(out_regs.r12, sentinel_first, "load_first ({tag}): r12");
            assert_eq!(out_regs.rflags & STATUS_FLAGS_MASK, 0x0881, "load_first ({tag}): flags");
            let mut expected = in_regs.clone();
            expected.r12 = sentinel_first;
            assert_non_rax_gprs_eq(&expected, &out_regs, &format!("load_first ({tag})"));
            assert_simd_eq(&in_regs, &out_regs, full_ymm, &format!("load_first ({tag})"));

            // store_second: [record, slot, 1] = rbx
            let mut in_regs = canary_regs(STATUS_FLAGS_MASK);
            in_regs.r14 = rec_addr;
            in_regs.r12 = slot;
            in_regs.rbx = sentinel_second;
            let mut out_regs = zeroed_regs();
            let spec = CallSpec {
                target: larp_track_store_second as *const () as usize,
                arg1: 0,
                arg2: 0,
                arg3: 0,
                push_args: 0,
                use_avx: u64::from(full_ymm),
            };
            unsafe { larp_test_invoke_with_canaries(&spec, &in_regs, &mut out_regs) };
            assert_eq!(out_regs.rax, in_regs.rax, "store_second ({tag}): rax");
            assert_eq!(out_regs.rflags & STATUS_FLAGS_MASK, STATUS_FLAGS_MASK, "store_second ({tag}): flags");
            assert_non_rax_gprs_eq(&in_regs, &out_regs, &format!("store_second ({tag})"));
            assert_simd_eq(&in_regs, &out_regs, full_ymm, &format!("store_second ({tag})"));

            // load_second: rbx = [record, slot, 1]
            let mut in_regs = canary_regs(0x0054); // ZF | AF | PF
            in_regs.r14 = rec_addr;
            in_regs.r12 = slot;
            in_regs.rbx = 0;
            let mut out_regs = zeroed_regs();
            let spec = CallSpec {
                target: larp_track_load_second as *const () as usize,
                arg1: 0,
                arg2: 0,
                arg3: 0,
                push_args: 0,
                use_avx: u64::from(full_ymm),
            };
            unsafe { larp_test_invoke_with_canaries(&spec, &in_regs, &mut out_regs) };
            assert_eq!(out_regs.rax, in_regs.rax, "load_second ({tag}): rax");
            assert_eq!(out_regs.rbx, sentinel_second, "load_second ({tag}): rbx");
            assert_eq!(out_regs.rflags & STATUS_FLAGS_MASK, 0x0054, "load_second ({tag}): flags");
            let mut expected = in_regs.clone();
            expected.rbx = sentinel_second;
            assert_non_rax_gprs_eq(&expected, &out_regs, &format!("load_second ({tag})"));
            assert_simd_eq(&in_regs, &out_regs, full_ymm, &format!("load_second ({tag})"));

            // clear_second: [record, slot, 1] = 0
            let mut in_regs = canary_regs(STATUS_FLAGS_MASK);
            in_regs.r13 = rec_addr;
            in_regs.rdi = slot;
            let mut out_regs = zeroed_regs();
            let spec = CallSpec {
                target: larp_track_clear_second as *const () as usize,
                arg1: 0,
                arg2: 0,
                arg3: 0,
                push_args: 0,
                use_avx: u64::from(full_ymm),
            };
            unsafe { larp_test_invoke_with_canaries(&spec, &in_regs, &mut out_regs) };
            assert_eq!(out_regs.rax, in_regs.rax, "clear_second ({tag}): rax");
            assert_eq!(out_regs.rflags & STATUS_FLAGS_MASK, STATUS_FLAGS_MASK, "clear_second ({tag}): flags");
            assert_non_rax_gprs_eq(&in_regs, &out_regs, &format!("clear_second ({tag})"));
            assert_simd_eq(&in_regs, &out_regs, full_ymm, &format!("clear_second ({tag})"));

            // clear_first: [record, slot, 0] = 0
            let mut in_regs = canary_regs(0x0805); // OF | PF | CF
            in_regs.r14 = rec_addr;
            in_regs.r12 = slot;
            let mut out_regs = zeroed_regs();
            let spec = CallSpec {
                target: larp_track_clear_first as *const () as usize,
                arg1: 0,
                arg2: 0,
                arg3: 0,
                push_args: 0,
                use_avx: u64::from(full_ymm),
            };
            unsafe { larp_test_invoke_with_canaries(&spec, &in_regs, &mut out_regs) };
            assert_eq!(out_regs.rax, in_regs.rax, "clear_first ({tag}): rax");
            assert_eq!(out_regs.rflags & STATUS_FLAGS_MASK, 0x0805, "clear_first ({tag}): flags");
            assert_non_rax_gprs_eq(&in_regs, &out_regs, &format!("clear_first ({tag})"));
            assert_simd_eq(&in_regs, &out_regs, full_ymm, &format!("clear_first ({tag})"));

            // Verify both slots were cleared to 0
            if slot < 5 {
                assert_eq!(record[slot as usize], 0);
                assert_eq!(record[5 + slot as usize], 0);
            } else {
                unsafe {
                    assert_eq!((*track_cell(rec_addr as usize, slot as usize, 0)).load(Ordering::Relaxed), 0);
                    assert_eq!((*track_cell(rec_addr as usize, slot as usize, 1)).load(Ordering::Relaxed), 0);
                }
            }
        }

        // Shadow view wrappers (fast path eax=16 < 80, slow path eax=96 >= 80)
        let mut src_view = [0x5Au8; 32];
        src_view[0] = 0x11;
        src_view[31] = 0x99;
        let views_arr: [usize; 3] = [0, src_view.as_ptr() as usize, 0];
        // Row with 5 slots of 16 bytes each ({views_ptr, count})
        let row_slots: [[usize; 2]; 5] = [
            [views_arr.as_ptr() as usize, 3],
            [views_arr.as_ptr() as usize, 3],
            [0, 0],
            [0, 0],
            [0, 0],
        ];
        let row_addr = row_slots.as_ptr() as usize as u64;

        for &(wrapper, name, is_r12) in &[
            (larp_shadow_view_r12 as *const () as usize, "shadow_view_r12", true),
            (larp_shadow_view_r15 as *const () as usize, "shadow_view_r15", false),
        ] {
            for &scaled in &[16u64, 96u64] {
                let mut in_regs = canary_regs(STATUS_FLAGS_MASK);
                in_regs.rax = scaled;
                in_regs.rdx = row_addr;
                in_regs.rcx = 1;
                let mut out_regs = zeroed_regs();
                let spec = CallSpec {
                    target: wrapper,
                    arg1: 0,
                    arg2: 0,
                    arg3: 0,
                    push_args: 0,
                    use_avx: u64::from(full_ymm),
                };
                unsafe { larp_test_invoke_with_canaries(&spec, &in_regs, &mut out_regs) };
                assert_eq!(out_regs.rflags & STATUS_FLAGS_MASK, STATUS_FLAGS_MASK, "{name} scaled={scaled}: flags");
                assert_simd_eq(&in_regs, &out_regs, full_ymm, &format!("{name} scaled={scaled}"));
                let got_ptr = if is_r12 { out_regs.r12 } else { out_regs.r15 };
                if scaled < 80 {
                    assert_eq!(got_ptr, src_view.as_ptr() as usize as u64, "{name} fast ptr");
                } else {
                    let copied = unsafe { std::slice::from_raw_parts(got_ptr as *const u8, 32) };
                    assert_eq!(copied, &src_view, "{name} slow view bytes");
                }
            }
        }
    }

    #[test]
    fn subrender_trampolines_have_valid_seh_pdata_entries() {
        #[repr(C)]
        struct RuntimeFunction {
            begin_address: u32,
            end_address: u32,
            unwind_data: u32,
        }
        #[repr(C, align(16))]
        struct Win64Context {
            raw: [u8; 0x4D0],
        }
        impl Win64Context {
            fn new() -> Self {
                Self { raw: [0; 0x4D0] }
            }
            fn set_u64(&mut self, offset: usize, val: u64) {
                self.raw[offset..offset + 8].copy_from_slice(&val.to_le_bytes());
            }
            fn get_u64(&self, offset: usize) -> u64 {
                u64::from_le_bytes(self.raw[offset..offset + 8].try_into().unwrap())
            }
        }
        const CTX_RSP: usize = 0x98;
        const CTX_RBP: usize = 0xA0;
        const CTX_RIP: usize = 0xF8;

        unsafe extern "system" {
            fn RtlLookupFunctionEntry(
                control_pc: u64,
                image_base: *mut u64,
                history_table: *mut std::ffi::c_void,
            ) -> *const RuntimeFunction;
            fn RtlVirtualUnwind(
                handler_type: u32,
                image_base: u64,
                control_pc: u64,
                function_entry: *const RuntimeFunction,
                context_record: *mut Win64Context,
                handler_data: *mut *mut std::ffi::c_void,
                establisher_frame: *mut u64,
                context_pointers: *mut std::ffi::c_void,
            ) -> *mut std::ffi::c_void;
        }

        let inner_and_slow: &[(&str, usize, usize)] = &[
            ("larp_track_cell", larp_track_cell as *const () as usize, 64),
            ("larp_shadow_view", larp_shadow_view as *const () as usize, 64),
            ("larp_shadow_view_r12_slow", larp_shadow_view_r12_slow as *const () as usize, 12),
            ("larp_shadow_view_r15_slow", larp_shadow_view_r15_slow as *const () as usize, 12),
            ("larp_track_load_first_slow", larp_track_load_first_slow as *const () as usize, 12),
            ("larp_track_store_first_slow", larp_track_store_first_slow as *const () as usize, 12),
            ("larp_track_clear_second_slow", larp_track_clear_second_slow as *const () as usize, 12),
            ("larp_track_load_second_slow", larp_track_load_second_slow as *const () as usize, 12),
            ("larp_track_store_second_slow", larp_track_store_second_slow as *const () as usize, 12),
            ("larp_track_clear_first_slow", larp_track_clear_first_slow as *const () as usize, 12),
        ];

        let fast_wrappers: &[(&str, usize)] = &[
            ("larp_shadow_view_r12", larp_shadow_view_r12 as *const () as usize),
            ("larp_shadow_view_r15", larp_shadow_view_r15 as *const () as usize),
            ("larp_track_load_first", larp_track_load_first as *const () as usize),
            ("larp_track_store_first", larp_track_store_first as *const () as usize),
            ("larp_track_clear_second", larp_track_clear_second as *const () as usize),
            ("larp_track_load_second", larp_track_load_second as *const () as usize),
            ("larp_track_store_second", larp_track_store_second as *const () as usize),
            ("larp_track_clear_first", larp_track_clear_first as *const () as usize),
        ];

        let verify_unwind = |label: &str,
                             image_base: u64,
                             entry: *const RuntimeFunction,
                             pc: u64,
                             rsp: u64,
                             rbp: u64,
                             expected_rip: u64,
                             expected_rbp: u64,
                             expected_rsp: u64| {
            let mut ctx = Win64Context::new();
            ctx.set_u64(CTX_RIP, pc);
            ctx.set_u64(CTX_RBP, rbp);
            ctx.set_u64(CTX_RSP, rsp);

            let mut handler_data = std::ptr::null_mut();
            let mut establisher = 0u64;
            unsafe {
                RtlVirtualUnwind(
                    0,
                    image_base,
                    pc,
                    entry,
                    &mut ctx,
                    &mut handler_data,
                    &mut establisher,
                    std::ptr::null_mut(),
                );
            }
            assert_eq!(ctx.get_u64(CTX_RIP), expected_rip, "{label}: RtlVirtualUnwind recovered wrong RIP");
            assert_eq!(ctx.get_u64(CTX_RBP), expected_rbp, "{label}: RtlVirtualUnwind recovered wrong RBP");
            assert_eq!(ctx.get_u64(CTX_RSP), expected_rsp, "{label}: RtlVirtualUnwind recovered wrong RSP");
        };

        // Strict Win64 Unwind v1 epilog pattern preceded by body `popfq`:
        // `popfq` (9D), `lea rsp, [rbp]` (48 8D 65 00), `pop rbp` (5D), `ret` (C3).
        const POPFQ_EPILOG_RET: [u8; 7] = [0x9D, 0x48, 0x8D, 0x65, 0x00, 0x5D, 0xC3];
        const POPFQ_EPILOG_PREFIX: [u8; 6] = [0x9D, 0x48, 0x8D, 0x65, 0x00, 0x5D];

        let mut fake_stack = [0u64; 128];
        let caller_ret = 0x0000_7FF6_1234_5678u64;
        let caller_rbp = 0x0000_00AA_BBCC_DDEEu64;
        fake_stack[101] = caller_ret; // [rbp + 8] return address
        fake_stack[100] = caller_rbp; // [rbp + 0] saved RBP
        let frame_rbp = (&fake_stack[100] as *const u64) as u64;
        let caller_rsp = (&fake_stack[102] as *const u64) as u64;
        let dynamic_rsp = (frame_rbp - 64 - 0x240) & !31u64;

        // Verify RtlVirtualUnwind across mid-body, pre-epilog `popfq`, and EVERY
        // instruction offset inside the epilog for both inner trampolines and all
        // 8 slow wrappers.
        for &(name, addr, body_off) in inner_and_slow {
            let mut image_base = 0u64;
            let entry = unsafe { RtlLookupFunctionEntry(addr as u64, &mut image_base, std::ptr::null_mut()) };
            assert!(!entry.is_null(), "{name} missing Win64 SEH RUNTIME_FUNCTION entry");
            let rf = unsafe { &*entry };
            assert!(
                rf.end_address > rf.begin_address,
                "{name} invalid RUNTIME_FUNCTION range: {:#x}..{:#x}",
                rf.begin_address,
                rf.end_address
            );
            assert!(image_base != 0, "{name} returned zero image_base");

            let begin = image_base + rf.begin_address as u64;
            let end = image_base + rf.end_address as u64;
            let code = unsafe { std::slice::from_raw_parts(begin as *const u8, (end - begin) as usize) };
            assert!(
                code.ends_with(&POPFQ_EPILOG_RET),
                "{name} must end with `popfq; lea rsp, [rbp]; pop rbp; ret`, got {:02X?}",
                &code[code.len().saturating_sub(12)..]
            );
            let epilog_start = end - 6; // `lea rsp, [rbp]`
            let body_rsp = if body_off >= 64 { dynamic_rsp } else { frame_rbp - 32 };

            // Mid-body (including past dynamic `and rsp, -32` for inner trampolines)
            verify_unwind(&format!("{name} mid-body"), image_base, entry, begin + body_off as u64, body_rsp, frame_rbp, caller_ret, caller_rbp, caller_rsp);
            // Body instruction immediately before epilog (`popfq`)
            verify_unwind(&format!("{name} pre-epilog popfq"), image_base, entry, epilog_start - 1, body_rsp, frame_rbp, caller_ret, caller_rbp, caller_rsp);
            // Epilog instruction 1: `lea rsp, [rbp]`
            verify_unwind(&format!("{name} epilog lea rsp,[rbp]"), image_base, entry, epilog_start, body_rsp, frame_rbp, caller_ret, caller_rbp, caller_rsp);
            // Epilog instruction 2: `pop rbp` (after `lea rsp, [rbp]`)
            verify_unwind(&format!("{name} epilog pop rbp"), image_base, entry, epilog_start + 4, frame_rbp, frame_rbp, caller_ret, caller_rbp, caller_rsp);
            // Epilog instruction 3: `ret` (after `pop rbp`)
            verify_unwind(&format!("{name} epilog ret"), image_base, entry, epilog_start + 5, frame_rbp + 8, caller_rbp, caller_ret, caller_rbp, caller_rsp);
        }

        // Verify all 8 fast wrappers at mid-body and EVERY instruction offset of
        // both their `ret` epilog and their tail-call `jmp $slow` epilog.
        for &(name, addr) in fast_wrappers {
            let mut image_base = 0u64;
            let entry = unsafe { RtlLookupFunctionEntry(addr as u64, &mut image_base, std::ptr::null_mut()) };
            assert!(!entry.is_null(), "{name} missing Win64 SEH RUNTIME_FUNCTION entry");
            let rf = unsafe { &*entry };
            assert!(rf.end_address > rf.begin_address && image_base != 0);

            let begin = image_base + rf.begin_address as u64;
            let end = image_base + rf.end_address as u64;
            let code = unsafe { std::slice::from_raw_parts(begin as *const u8, (end - begin) as usize) };

            let mut epilog_matches = Vec::new();
            for i in 0..=code.len().saturating_sub(POPFQ_EPILOG_PREFIX.len() + 1) {
                if code[i..i + POPFQ_EPILOG_PREFIX.len()] == POPFQ_EPILOG_PREFIX {
                    let term = code[i + POPFQ_EPILOG_PREFIX.len()];
                    if term == 0xC3 || term == 0xEB || term == 0xE9 {
                        epilog_matches.push((i, term));
                    }
                }
            }
            assert_eq!(
                epilog_matches.len(),
                2,
                "{name} must contain both fast-ret and tail-jmp Win64 v1 epilogs, found {epilog_matches:X?}"
            );

            verify_unwind(&format!("{name} mid-body"), image_base, entry, begin + 5, frame_rbp - 8, frame_rbp, caller_ret, caller_rbp, caller_rsp);
            for (idx, term) in epilog_matches {
                let kind = if term == 0xC3 { "ret" } else { "jmp" };
                let epilog_start = begin + idx as u64 + 1; // `lea rsp, [rbp]`
                verify_unwind(&format!("{name} ({kind}) pre-epilog popfq"), image_base, entry, epilog_start - 1, frame_rbp - 8, frame_rbp, caller_ret, caller_rbp, caller_rsp);
                verify_unwind(&format!("{name} ({kind}) epilog lea rsp,[rbp]"), image_base, entry, epilog_start, frame_rbp, frame_rbp, caller_ret, caller_rbp, caller_rsp);
                verify_unwind(&format!("{name} ({kind}) epilog pop rbp"), image_base, entry, epilog_start + 4, frame_rbp, frame_rbp, caller_ret, caller_rbp, caller_rsp);
                verify_unwind(&format!("{name} ({kind}) epilog {kind}"), image_base, entry, epilog_start + 5, frame_rbp + 8, caller_rbp, caller_ret, caller_rbp, caller_rsp);
            }
        }
    }

    #[test]
    fn subrender_view_cache_refreshes_source_and_handles_slot_collisions() {
        assert_eq!(std::mem::align_of::<Shard<ShadowViewKey, usize>>(), 64);

        let mut src_a1 = [0x11u8; 32];
        src_a1[0] = 0xA1;
        src_a1[31] = 0x1A;
        let mut src_a2 = [0x22u8; 32];
        src_a2[0] = 0xA2;
        src_a2[31] = 0x2A;
        let mut src_b = [0x33u8; 32];
        src_b[0] = 0xB3;
        src_b[31] = 0x3B;

        let views_a: [AtomicUsize; 4] = [
            AtomicUsize::new(0),
            AtomicUsize::new(src_a1.as_ptr() as usize),
            AtomicUsize::new(src_b.as_ptr() as usize),
            AtomicUsize::new(0),
        ];
        let row_a_storage: [usize; 1] = [views_a.as_ptr() as usize];
        let row_a = row_a_storage.as_ptr() as usize;

        let scaled_a = 5usize << 4;
        let index_a = 1usize;
        let key_a: ShadowViewKey = (row_a, scaled_a >> 4, index_a);
        let slot_a = (hash_view_key(key_a) as usize) & (VIEW_TLS_SLOTS - 1);

        // First call populates shard + VIEW_CACHE.
        let ptr_a = shadow_view(row_a, scaled_a, index_a);
        assert_ne!(ptr_a, 0);
        assert_eq!(unsafe { std::slice::from_raw_parts(ptr_a as *const u8, 32) }, &src_a1);

        // Mutate the source bytes in place AND swap the source pointer in `views_a[1]`.
        // The second call MUST hit VIEW_CACHE (returning the exact same stable destination
        // pointer `ptr_a`) while re-reading the new source pointer and refreshing all 32 bytes.
        src_a1.fill(0xEE);
        views_a[1].store(src_a2.as_ptr() as usize, Ordering::Release);
        let ptr_a_hit = shadow_view(row_a, scaled_a, index_a);
        assert_eq!(ptr_a_hit, ptr_a, "VIEW_CACHE hit must return stable destination ptr");
        assert_eq!(
            unsafe { std::slice::from_raw_parts(ptr_a as *const u8, 32) },
            &src_a2,
            "VIEW_CACHE hit must re-read source pointer and refresh all 32 bytes"
        );

        // Find a distinct key `(row_a, scaled_b >> 4, index_b)` that collides in the exact same
        // VIEW_CACHE TLS slot `slot_a`.
        let mut colliding_scaled = None;
        for thread_idx in 6usize..10_000 {
            let candidate_key: ShadowViewKey = (row_a, thread_idx, 2);
            if ((hash_view_key(candidate_key) as usize) & (VIEW_TLS_SLOTS - 1)) == slot_a {
                colliding_scaled = Some(thread_idx << 4);
                break;
            }
        }
        let scaled_b = colliding_scaled.expect("must find a colliding key in VIEW_TLS_SLOTS");

        let ptr_b = shadow_view(row_a, scaled_b, 2);
        assert_ne!(ptr_b, ptr_a, "colliding TLS slot key must not alias ptr_a");
        assert_eq!(unsafe { std::slice::from_raw_parts(ptr_b as *const u8, 32) }, &src_b);
        assert_eq!(
            unsafe { std::slice::from_raw_parts(ptr_a as *const u8, 32) },
            &src_a2,
            "colliding key must not corrupt ptr_a destination bytes"
        );

        // Re-querying key_a after TLS eviction must still return the original stable `ptr_a`
        // and refresh its contents if `src_a2` changed.
        src_a2[15] = 0x77;
        let ptr_a_again = shadow_view(row_a, scaled_a, index_a);
        assert_eq!(ptr_a_again, ptr_a, "re-query after TLS eviction must reuse permanent ptr_a");
        assert_eq!(unsafe { std::slice::from_raw_parts(ptr_a as *const u8, 32) }, &src_a2);
    }

    #[test]
    fn subrender_sharded_track_preserves_clearing_and_concurrency() {
        assert_eq!(std::mem::align_of::<Shard<usize, TrackCells>>(), 64);

        // 1. Record clearing (`track_made`) remains visible through TLS TRACK_CACHE hits.
        let rec = 0x7000_1234_0000usize;
        let c0 = track_cell(rec, 5, 0);
        let c5 = track_cell(rec, 7, 1);
        unsafe {
            (*c0).store(0x1234_5678, Ordering::Relaxed);
            (*c5).store(0x8765_4321, Ordering::Relaxed);
        }
        // Clear from a different thread to verify cross-thread shard visibility.
        std::thread::spawn(move || track_made(rec, 0)).join().unwrap();
        // Subsequent TLS cache hits on this thread must return the same addresses, now zeroed.
        assert_eq!(track_cell(rec, 5, 0), c0);
        assert_eq!(track_cell(rec, 7, 1), c5);
        unsafe {
            assert_eq!((*c0).load(Ordering::Relaxed), 0);
            assert_eq!((*c5).load(Ordering::Relaxed), 0);
        }

        // 2. TLS slot collision on TRACK_CACHE must distinguish full `entry` keys.
        let slot_rec = (hash_track_key(rec) as usize) & (TRACK_TLS_SLOTS - 1);
        let mut colliding_rec = None;
        for delta in 1usize..10_000 {
            let candidate = rec + delta * 64;
            if ((hash_track_key(candidate) as usize) & (TRACK_TLS_SLOTS - 1)) == slot_rec {
                colliding_rec = Some(candidate);
                break;
            }
        }
        let rec2 = colliding_rec.expect("must find a colliding key in TRACK_TLS_SLOTS");
        let c0_rec2 = track_cell(rec2, 5, 0);
        assert_ne!(c0_rec2, c0, "colliding TRACK_CACHE slot must not alias distinct records");
        assert_eq!(track_cell(rec, 5, 0), c0, "evicted TRACK_CACHE entry must recover exact allocation");

        // 3. Concurrent multi-thread lookups across all 64 shards agree on identical pointers.
        const THREADS: usize = 8;
        const RECORDS: usize = 256;
        let base_key = 0x7100_0000_0000usize;
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(THREADS));
        let mut handles = Vec::with_capacity(THREADS);
        for t in 0..THREADS {
            let b = barrier.clone();
            handles.push(std::thread::spawn(move || {
                b.wait();
                let mut ptrs = Vec::with_capacity(RECORDS);
                for i in 0..RECORDS {
                    let key = base_key + i * 64;
                    let slot = 5 + ((i + t) % 3);
                    let kind = (i + t) % 2;
                    let p = track_cell(key, slot, kind);
                    unsafe {
                        (*p).store((t as u64) + 1, Ordering::Relaxed);
                    }
                    // Also record canonical (slot=5, kind=0) pointer for cross-thread equality check.
                    ptrs.push(track_cell(key, 5, 0) as usize);
                }
                ptrs
            }));
        }
        let results: Vec<Vec<usize>> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        for thread_ptrs in &results[1..] {
            assert_eq!(thread_ptrs, &results[0], "all threads must observe identical permanent cell pointers");
        }
        // Clear every record and confirm every cell returns to 0.
        for i in 0..RECORDS {
            let key = base_key + i * 64;
            track_made(key, 0);
            for slot in 5..=7 {
                for kind in 0..=1 {
                    let p = track_cell(key, slot, kind);
                    assert_eq!(unsafe { (*p).load(Ordering::Relaxed) }, 0);
                }
            }
        }
    }

    #[test]
    fn subrender_worker_scaling_and_env_override() {
        // Default adaptive scaling across CPU thread counts (stock floor BUILT = 5, cap = 8).
        assert_eq!(default_workers(0, 8), BUILT);
        assert_eq!(default_workers(2, 8), BUILT);
        assert_eq!(default_workers(4, 8), BUILT);
        assert_eq!(default_workers(8, 8), BUILT);
        assert_eq!(default_workers(10, 8), BUILT);
        assert_eq!(default_workers(12, 8), 6);
        assert_eq!(default_workers(14, 8), 7);
        assert_eq!(default_workers(16, 8), 8);
        assert_eq!(default_workers(32, 8), 8);

        // `resolve_workers` without env override returns None at stock floor, Some(n) above BUILT.
        assert_eq!(resolve_workers(4, 8, None), None);
        assert_eq!(resolve_workers(8, 8, None), None);
        assert_eq!(resolve_workers(10, 8, None), None);
        assert_eq!(resolve_workers(12, 8, None), Some(6));
        assert_eq!(resolve_workers(14, 8, None), Some(7));
        assert_eq!(resolve_workers(16, 8, None), Some(8));
        assert_eq!(resolve_workers(32, 8, None), Some(8));

        // Respects `most` cap and stock-count floor even if `most` is smaller.
        assert_eq!(default_workers(16, 6), 6);
        assert_eq!(resolve_workers(16, 6, None), Some(6));
        assert_eq!(default_workers(16, 5), 5);
        assert_eq!(resolve_workers(16, 5, None), None);

        // Explicit `LARP_SUBRENDER_WORKERS` override wins over adaptive default.
        assert_eq!(resolve_workers(8, 8, Some("6")), Some(6));
        assert_eq!(resolve_workers(8, 8, Some("8")), Some(8));
        assert_eq!(resolve_workers(8, 8, Some("5")), None);
        assert_eq!(resolve_workers(16, 8, Some("5")), None);
        assert_eq!(resolve_workers(16, 8, Some(" 7 ")), Some(7));
        assert_eq!(resolve_workers(16, 8, Some("8")), Some(8));
        // Out-of-range or malformed values fall back to stock (None).
        assert_eq!(resolve_workers(16, 8, Some("4")), None);
        assert_eq!(resolve_workers(16, 8, Some("9")), None);
        assert_eq!(resolve_workers(16, 8, Some("invalid")), None);
    }
}
