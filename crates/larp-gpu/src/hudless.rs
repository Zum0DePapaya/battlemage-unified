//! The colour of a presented frame without the title's interface, for
//! frame generation's UI exclusion (DLSS-G's `DLSSG.HUDLess`, FSR's
//! `hudless`): where the interface is drawn into the texture the title
//! presents by one triangle of the interface composite, the texture as it
//! is before that draw is copied into one of our textures in front of it,
//! and the present after the list's submission tags the frame with the
//! copy. Mirrors `victory-gpu`'s `streamline.rs` hudless capture.
//!
//! A copy is recorded by [`before_target_draw`], called from
//! `crate::draw` before a draw into a single colour target with no
//! depth, while frame generation is on ([`wanted`]): the target is one
//! the title presents ([`SHOWN`]) and the draw is the title's interface
//! composite ([`INTERFACE_COMPOSITE`]; `triangle`: one triangle, one
//! instance). One copy a list ([`crate::host::HostList::hudless`]); a
//! list that recorded one has it taken at its submission
//! ([`submitted`], from `crate::host`), and the present of its target
//! ([`presented`], from `crate::dlssfg`) takes the first copy submitted
//! for it since the target's last present.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use windows::Win32::Graphics::Direct3D12::{
    D3D12_RESOURCE_DIMENSION_TEXTURE2D, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST,
    ID3D12Resource,
};
use windows::core::Interface;

use crate::host::HostList;
use crate::object::This;
use crate::pipeline::host::HostPipeline;

/// The title's interface composite where the interface is no plane of the
/// present: one triangle that blends the interface target over the
/// frame's colour, the frame's last draw into the texture it presents.
/// The hashes are the shaders' content hashes (`pipeline.rs` `Shader::hash`,
/// blake3's first 16 hex digits), as `victory-gpu` names the same draw.
pub(crate) const INTERFACE_COMPOSITE: [&str; 2] = ["0602c2384acbb3b2", "a78d088fa55aa495"];

/// Whether draws are looked at for the colour without the interface:
/// frame generation is on (`crate::dlssfg`), and the capture has not been
/// switched off with `LARP_FG_HUDLESS=0` (the escape hatch if the composite
/// detection ever misbehaves on a machine: frame generation then works
/// exactly as it did before this capture existed).
#[inline]
pub(crate) fn wanted() -> bool {
    static OFF: AtomicBool = AtomicBool::new(false);
    static CHECKED: AtomicBool = AtomicBool::new(false);
    if !CHECKED.load(Ordering::Relaxed) {
        let off = std::env::var("LARP_FG_HUDLESS")
            .is_ok_and(|v| matches!(v.trim(), "0" | "off" | "false" | "no"));
        OFF.store(off, Ordering::Relaxed);
        CHECKED.store(true, Ordering::Relaxed);
        if off {
            tracing::info!("hudless: LARP_FG_HUDLESS=0, interface capture off");
        }
    }
    wanted_with(OFF.load(Ordering::Relaxed), crate::dlssfg::generated_each(), crate::xefg::wants_hudless())
}

#[inline]
fn wanted_with(off: bool, generated: u32, xefg_wants: bool) -> bool {
    !off && (generated != 0 || xefg_wants)
}

/// The host textures of the last presents (their addresses): the textures
/// the title presents (it has two, in turn).
static SHOWN: [AtomicUsize; 4] = [const { AtomicUsize::new(0) }; 4];
/// XeFG capture generation that registered each `SHOWN` slot (0 for legacy DLSS/FSR).
static SHOWN_XEFG_GEN: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
static SHOWN_NEXT: AtomicU32 = AtomicU32::new(0);

/// Monotonic generation for XeFG HUD-less captures and `SHOWN` associations.
/// Advanced BEFORE draining on leaving XeFG, AUTO, resize/reinit, destroy, or live off.
static XEFG_GENERATION: AtomicU64 = AtomicU64::new(1);

/// Which frame-generation consumer owns a recorded HUD-less capture or draw observation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CaptureOwner {
    Legacy,
    XeFg { generation: u64 },
}

/// Outcome of consuming a presented frame's HUD-less capture for Intel XeFG.
pub(crate) enum XefgHudless {
    /// Valid HUD-less capture matching exact address, size, normalized format, and generation.
    Captured(ID3D12Resource, Arc<()>),
    /// Positive per-frame evidence that `shown` had one scene draw, zero UI composite
    /// draws, zero capture failures/mismatches, and was already registered in this generation.
    /// Caller must still verify `!overlay_shown && over.is_empty()`.
    ConfirmedUiFree,
    /// Missing, failed, busy, first-frame, mismatched, or otherwise ambiguous capture.
    Ambiguous,
}

/// Number of hudless capture textures kept in the ring.
const RING_SLOTS: usize = 6;

/// A copy of a presented texture taken in front of the interface composite.
struct Copied<T = ID3D12Resource> {
    id: u64,
    owner: CaptureOwner,
    /// The host texture copied (its address).
    target: usize,
    /// A resize can reuse the address. Match the normalized ring format too.
    size: [u32; 2],
    format: i32,
    texture: T,
    /// GPU lease keeping the ring slot reserved until both the recording host
    /// list and any frame-generation command list reading it have retired.
    lease: Arc<()>,
}

/// Per-list draw observation for a presented XeFG target, used to prove
/// UI-free frames positively rather than inferring from a missing capture.
#[derive(Clone, Copy, Debug)]
struct FrameObs {
    id: u64,
    owner: CaptureOwner,
    target: usize,
    scene_draws: u32,
    tainted: bool,
}

/// The copies recorded in lists not submitted yet, and those submitted and
/// not presented yet, in submission order.
static HUD_PENDING: Mutex<Vec<Copied>> = Mutex::new(Vec::new());
static HUD_SUBMITTED: Mutex<Vec<Copied>> = Mutex::new(Vec::new());
static HUD_NEXT_ID: AtomicU64 = AtomicU64::new(0);

static OBS_PENDING: Mutex<Vec<FrameObs>> = Mutex::new(Vec::new());
static OBS_SUBMITTED: Mutex<Vec<FrameObs>> = Mutex::new(Vec::new());
static OBS_NEXT_ID: AtomicU64 = AtomicU64::new(0);

#[inline]
fn current_capture_owner() -> Option<CaptureOwner> {
    if crate::xefg::wants_hudless() {
        Some(CaptureOwner::XeFg { generation: XEFG_GENERATION.load(Ordering::Acquire) })
    } else if crate::dlssfg::generated_each() != 0 {
        Some(CaptureOwner::Legacy)
    } else {
        None
    }
}

#[inline]
fn owner_valid_with(owner: CaptureOwner, xefg_gen: u64, xefg_wants: bool) -> bool {
    match owner {
        CaptureOwner::Legacy => true,
        CaptureOwner::XeFg { generation } => xefg_wants && generation == xefg_gen,
    }
}

#[inline]
fn owner_still_valid(owner: CaptureOwner) -> bool {
    owner_valid_with(owner, XEFG_GENERATION.load(Ordering::Acquire), crate::xefg::wants_hudless())
}

fn note_list_obs(list: &HostList, owner: CaptureOwner, target: usize, is_composite: bool) {
    let CaptureOwner::XeFg { .. } = owner else {
        return;
    };
    let mut pending = lock(&OBS_PENDING);
    if !owner_still_valid(owner) {
        return;
    }
    let existing = list.hudless_obs();
    if existing != 0
        && let Some(obs) = pending.iter_mut().find(|o| o.id == existing)
    {
        if obs.target != target || obs.owner != owner || is_composite {
            obs.tainted = true;
        } else {
            obs.scene_draws = obs.scene_draws.saturating_add(1);
        }
        return;
    }
    let id = OBS_NEXT_ID.fetch_add(1, Ordering::Relaxed) + 1;
    pending.retain(|o| id.saturating_sub(o.id) < 32);
    pending.push(FrameObs {
        id,
        owner,
        target,
        scene_draws: u32::from(!is_composite),
        tainted: is_composite,
    });
    list.mark_hudless_obs(id);
}

/// The textures the copies go to in turn (a present reads one while later
/// lists may already be recorded), with their size, format, and per-slot
/// GPU leases.
struct HudlessTextures {
    size: [u32; 2],
    format: i32,
    textures: [ID3D12Resource; RING_SLOTS],
    leases: [Weak<()>; RING_SLOTS],
}

static HUD_TEXTURES: Mutex<Option<HudlessTextures>> = Mutex::new(None);

// Since the last line about it (every ten seconds): copies recorded,
// presents tagged with one, presents with frame generation on that had
// none, composite draws, those after a copy in their list, draws of other
// pipelines into a presented texture, copies with no free texture.
static HUD_COUNTS: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];
const HUD_COPIES: usize = 0;
const HUD_TAGGED: usize = 1;
const HUD_MISSING: usize = 2;
const HUD_COMPOSITES: usize = 3;
const HUD_AGAIN: usize = 4;
const HUD_OTHERS: usize = 5;
const HUD_BUSY: usize = 6;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// What the card's time in the copy [`before_target_draw`] records goes
/// under (`crate::cardzones`): the draw behind it takes a mark of its own.
pub(crate) const CARD_COPY: &str =
    "layer: frame generation's copy of the colour without the interface";

/// Before a draw of `pipeline` into `target` alone (no depth), with frame
/// generation: if `target` is a texture the title presents and the draw is
/// the title's interface composite ([`INTERFACE_COMPOSITE`]; `triangle`:
/// one triangle, one instance), the target as it is now, the frame
/// without the interface, is copied into a texture of ours, recorded into
/// `list` in front of the draw; the present after the list's submission
/// takes it as the colour without the interface. One copy a list. Other
/// pipelines that draw into a presented texture are named in the log once
/// each with their shader hashes: the interface is in the copy if one of
/// them draws it before the composite, and the hashes say whether the
/// composite's are [`INTERFACE_COMPOSITE`]'s.
pub(crate) fn before_target_draw(list: &HostList, target: This, pipeline: &HostPipeline, triangle: bool) {
    let Some(owner) = current_capture_owner() else { return };
    let Some(texture) = crate::resource::host_resource(target) else { return };
    let shown = texture.as_raw() as usize;
    let shown_matches = match owner {
        CaptureOwner::Legacy => SHOWN.iter().any(|s| s.load(Ordering::Relaxed) == shown),
        CaptureOwner::XeFg { generation } => (0..SHOWN.len()).any(|i| {
            SHOWN[i].load(Ordering::Acquire) == shown
                && SHOWN_XEFG_GEN[i].load(Ordering::Acquire) == generation
        }),
    };
    if !shown_matches {
        return;
    }
    let composite =
        triangle && INTERFACE_COMPOSITE.iter().all(|hash| pipeline.stages.iter().any(|s| s.shader.hash == *hash));
    if !composite {
        note_list_obs(list, owner, shown, false);
        HUD_COUNTS[HUD_OTHERS].fetch_add(1, Ordering::Relaxed);
        static SEEN: Mutex<Vec<usize>> = Mutex::new(Vec::new());
        let key = std::ptr::from_ref(pipeline) as usize;
        let mut seen = lock(&SEEN);
        if !seen.contains(&key) && seen.len() < 24 {
            seen.push(key);
            let hashes: Vec<&str> = pipeline.stages.iter().map(|s| s.shader.hash.as_str()).collect();
            tracing::info!(
                pipeline = %pipeline.name,
                state = %pipeline.state,
                triangle,
                hashes = ?hashes,
                after_the_copy_in_its_list = list.hudless() != 0,
                "frame generation: this pipeline draws into the texture the title presents (the scene's \
                 composite does; an interface drawn here before the interface composite would be in the \
                 colour without the interface)"
            );
        }
        return;
    }
    // Always taint UI-free observation before any fallible copy step so a busy
    // ring or failed composite capture is never mistaken for a UI-free frame.
    note_list_obs(list, owner, shown, true);
    HUD_COUNTS[HUD_COMPOSITES].fetch_add(1, Ordering::Relaxed);
    if list.hudless() != 0 {
        HUD_COUNTS[HUD_AGAIN].fetch_add(1, Ordering::Relaxed);
        return;
    }
    let id = HUD_NEXT_ID.fetch_add(1, Ordering::Relaxed) + 1;
    // The target's host copy and the layout it is in at this point of the
    // list's recording: the copy's barriers bracket from and back to it.
    let Some(host_texture) = crate::resource::host_copy(target) else { return };
    let Some(layout) = list.layout_now(&host_texture) else {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Ordering::Relaxed) {
            tracing::warn!(
                "frame generation: the presented texture has more than one subresource; no colour without \
                 the interface is copied for it (said once)"
            );
        }
        return;
    };
    let Some((copy, lease, size, format)) = hudless_texture(texture, id) else { return };
    crate::cardzones::own(list, CARD_COPY);
    // To a layout that holds the copy's read, the copy, back to the layout
    // the draw's own preparation finds it in.
    let [to, back] = crate::barriers::around_texture(&host_texture, crate::barriers::WHOLE, layout, crate::barriers::ACCESS_COPY_SOURCE);
    list.note_barrier_none(
        &host_texture,
        to.sync[0] == crate::barriers::SYNC_NONE,
        back.sync[1] == crate::barriers::SYNC_NONE,
    );
    list.noted_barrier();
    let l = list.list7();
    crate::barriers::record_textures(l, std::slice::from_ref(&to));
    // SAFETY: an open list; the source is in a copy-source layout in it,
    // ours is a copy's destination; same size, one level, formats of one
    // family.
    unsafe { l.CopyResource(&copy, texture) };
    crate::barriers::record_textures(l, std::slice::from_ref(&back));
    list.keep(&copy);
    // The host copy outlives the title's release of its resource until the
    // list has run, and the lease keeps this ring slot reserved until the
    // title command list retires on the GPU.
    list.hold(Box::new(host_texture));
    list.hold(Box::new(lease.clone()));
    let mut pending = lock(&HUD_PENDING);
    if !owner_still_valid(owner) {
        return;
    }
    pending.retain(|c| id.saturating_sub(c.id) < 16);
    pending.push(Copied { id, owner, target: shown, size, format, texture: copy, lease });
    drop(pending);
    list.mark_hudless(id);
    HUD_COUNTS[HUD_COPIES].fetch_add(1, Ordering::Relaxed);
    static ONCE: AtomicBool = AtomicBool::new(false);
    if !ONCE.swap(true, Ordering::Relaxed) {
        // SAFETY: a live texture.
        let desc = unsafe { texture.GetDesc() };
        tracing::info!(
            width = desc.Width,
            height = desc.Height,
            format = desc.Format.0,
            pipeline = %pipeline.name,
            state = %pipeline.state,
            "frame generation: the colour without the interface is copied in front of the title's \
             interface composite (first time)"
        );
    }
}

/// Picks the first free slot from `start` around the ring (`strong_count() == 0`),
/// installs a fresh `Weak<()>` in that slot, and returns `(slot_index, Arc<()>)`.
fn acquire_lease_slot(leases: &mut [Weak<()>; RING_SLOTS], start: usize) -> Option<(usize, Arc<()>)> {
    for i in 0..RING_SLOTS {
        let pick = (start + i) % RING_SLOTS;
        if leases[pick].strong_count() == 0 {
            let lease = Arc::new(());
            leases[pick] = Arc::downgrade(&lease);
            return Some((pick, lease));
        }
    }
    None
}

/// One of the six textures the colour without the interface is copied to
/// (the first of them, from `id` on, whose GPU lease has no strong owners),
/// made like `target` in the swap chain's format; `None` if `target` is no
/// plain 2D texture of a format that is shown, or all six slots are leased.
fn hudless_texture(target: &ID3D12Resource, id: u64) -> Option<(ID3D12Resource, Arc<()>, [u32; 2], i32)> {
    // SAFETY: a live texture.
    let desc = unsafe { target.GetDesc() };
    let plain = desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
        && desc.DepthOrArraySize == 1
        && desc.MipLevels == 1
        && desc.SampleDesc.Count == 1;
    let format = crate::host::swap_format(desc.Format).filter(|_| plain);
    let Some(format) = format else {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Ordering::Relaxed) {
            tracing::warn!(
                format = desc.Format.0,
                levels = desc.MipLevels,
                samples = desc.SampleDesc.Count,
                "frame generation: the presented texture cannot be copied for the colour without the \
                 interface; none is tagged (said once)"
            );
        }
        return None;
    };
    let size = [desc.Width as u32, desc.Height];
    let mut slot = lock(&HUD_TEXTURES);
    if slot.as_ref().is_none_or(|t| t.size != size || t.format != format.0) {
        let mut ours = desc;
        ours.Format = format;
        ours.Flags = D3D12_RESOURCE_FLAG_NONE;
        ours.Alignment = 0;
        let textures = (0..RING_SLOTS)
            .map(|_| crate::dlssfg::texture(&ours, D3D12_RESOURCE_STATE_COPY_DEST))
            .collect::<Option<Vec<_>>>()?;
        let textures: [ID3D12Resource; RING_SLOTS] = textures.try_into().ok()?;
        let leases = std::array::from_fn(|_| Weak::new());
        *slot = Some(HudlessTextures { size, format: format.0, textures, leases });
    }
    let ring = slot.as_mut()?;
    if let Some((pick, lease)) = acquire_lease_slot(&mut ring.leases, id as usize) {
        return Some((ring.textures[pick].clone(), lease, size, format.0));
    }
    drop(slot);
    HUD_COUNTS[HUD_BUSY].fetch_add(1, Ordering::Relaxed);
    None
}

fn discard_pending<T>(pending: &mut Vec<Copied<T>>, id: u64) -> bool {
    if id == 0 {
        return false;
    }
    if let Some(i) = pending.iter().position(|c| c.id == id) {
        pending.swap_remove(i);
        true
    } else {
        false
    }
}

/// Drops an unsubmitted copy recorded in a host list that was reset or cleared
/// without submitting, releasing its `HUD_PENDING` slot lease immediately.
pub(crate) fn discard(id: u64) {
    if id == 0 {
        return;
    }
    let mut pending = lock(&HUD_PENDING);
    discard_pending(&mut pending, id);
}

/// Drops an unsubmitted XeFG UI-free observation when a list resets or drops.
pub(crate) fn discard_obs(id: u64) {
    if id == 0 {
        return;
    }
    let mut pending = lock(&OBS_PENDING);
    if let Some(i) = pending.iter().position(|o| o.id == id) {
        pending.swap_remove(i);
    }
}

fn push_submitted_entry<T>(submitted: &mut Vec<Copied<T>>, copied: Copied<T>, xefg_gen: u64, xefg_wants: bool) {
    if !owner_valid_with(copied.owner, xefg_gen, xefg_wants) {
        return;
    }
    if submitted.len() >= 8 {
        submitted.remove(0);
    }
    submitted.push(copied);
}

/// A host list that recorded copy `id` of the colour without the interface
/// is submitted (in submission order, before the present that follows it).
pub(crate) fn submitted(id: u64) {
    if id == 0 {
        return;
    }
    let copied = {
        let mut pending = lock(&HUD_PENDING);
        let at = pending.iter().position(|c| c.id == id);
        at.map(|i| pending.swap_remove(i))
    };
    if let Some(copied) = copied {
        let mut submitted = lock(&HUD_SUBMITTED);
        let xefg_gen = XEFG_GENERATION.load(Ordering::Acquire);
        let xefg_wants = crate::xefg::wants_hudless();
        push_submitted_entry(&mut submitted, copied, xefg_gen, xefg_wants);
    }
}

/// Moves a host list's XeFG draw observation from pending to submitted.
pub(crate) fn submitted_obs(id: u64) {
    if id == 0 {
        return;
    }
    let obs = {
        let mut pending = lock(&OBS_PENDING);
        let at = pending.iter().position(|o| o.id == id);
        at.map(|i| pending.swap_remove(i))
    };
    if let Some(obs) = obs {
        let mut submitted = lock(&OBS_SUBMITTED);
        if !owner_still_valid(obs.owner) {
            return;
        }
        if submitted.len() >= 16 {
            submitted.remove(0);
        }
        submitted.push(obs);
    }
}

fn retain_generation_captures<T>(
    pending: &Mutex<Vec<Copied<T>>>,
    submitted: &Mutex<Vec<Copied<T>>>,
    min_xefg_gen: u64,
) {
    let keep = |c: &Copied<T>| !matches!(c.owner, CaptureOwner::XeFg { generation } if generation < min_xefg_gen);
    lock(pending).retain(keep);
    lock(submitted).retain(keep);
}

/// Advances XeFG's capture generation BEFORE draining outgoing XeFG captures
/// and stale `SHOWN` associations so delayed submissions cannot repopulate the
/// queue. Legacy DLSS/FSR captures and `SHOWN` entries are untouched.
pub(crate) fn invalidate_xefg() {
    let new_gen = XEFG_GENERATION.fetch_add(1, Ordering::AcqRel).saturating_add(1);
    for i in 0..SHOWN.len() {
        let g = SHOWN_XEFG_GEN[i].load(Ordering::Acquire);
        if g != 0 && g < new_gen {
            SHOWN[i].store(0, Ordering::Release);
            SHOWN_XEFG_GEN[i].store(0, Ordering::Release);
        }
    }
    retain_generation_captures(&HUD_PENDING, &HUD_SUBMITTED, new_gen);
    let keep_obs = |o: &FrameObs| !matches!(o.owner, CaptureOwner::XeFg { generation } if generation < new_gen);
    lock(&OBS_PENDING).retain(keep_obs);
    lock(&OBS_SUBMITTED).retain(keep_obs);
    report_counts();
}

/// Legacy oldest-first selection used by `crate::dlssfg` (unchanged contract).
fn take_copied<T>(
    submitted: &mut Vec<Copied<T>>,
    addr: usize,
    size: [u32; 2],
    format: Option<i32>,
) -> Option<Copied<T>> {
    let first = submitted
        .iter()
        .position(|c| {
            c.owner == CaptureOwner::Legacy
                && c.target == addr
                && c.size == size
                && Some(c.format) == format
        })
        .map(|i| submitted.remove(i));
    // All earlier-frame copies for this address expire, including mismatches.
    submitted.retain(|c| c.target != addr);
    first
}

/// XeFG newest-first selection in `generation`: removes the newest matching
/// capture for `addr`/`size`/`format`, expires every other same-address record
/// (including mismatches and stale generations), and preserves other addresses.
/// Returns `(winner, had_same_addr_records)`.
fn take_copied_xefg<T>(
    submitted: &mut Vec<Copied<T>>,
    generation: u64,
    addr: usize,
    size: [u32; 2],
    format: Option<i32>,
) -> (Option<Copied<T>>, bool) {
    let had_same_addr = submitted.iter().any(|c| c.target == addr);
    let newest = submitted
        .iter()
        .rposition(|c| {
            c.owner == CaptureOwner::XeFg { generation }
                && c.target == addr
                && c.size == size
                && Some(c.format) == format
        })
        .map(|i| submitted.remove(i));
    submitted.retain(|c| c.target != addr);
    (newest, had_same_addr)
}

fn classify_missing_xefg(
    was_known: bool,
    had_same_addr_capture: bool,
    obs: &[FrameObs],
    generation: u64,
) -> bool {
    if !was_known || had_same_addr_capture {
        return false;
    }
    let mut scene_draws = 0u32;
    let mut tainted = false;
    for o in obs {
        if o.owner != (CaptureOwner::XeFg { generation }) {
            continue;
        }
        scene_draws = scene_draws.saturating_add(o.scene_draws);
        tainted |= o.tainted;
    }
    scene_draws == 1 && !tainted
}

/// At a present of host texture `shown`: it is one the title presents
/// ([`SHOWN`]), and the first copy of it submitted since its last present,
/// if any, is the frame's colour without the interface. Called for every
/// DLSS/FSR present: a copy is never left for a later frame's present to take.
pub(crate) fn presented(shown: &ID3D12Resource) -> Option<(ID3D12Resource, Arc<()>)> {
    let shown_addr = shown.as_raw() as usize;
    if let Some(i) = (0..SHOWN.len()).find(|&i| SHOWN[i].load(Ordering::Acquire) == shown_addr) {
        SHOWN_XEFG_GEN[i].store(0, Ordering::Release);
    } else {
        let slot = SHOWN_NEXT.fetch_add(1, Ordering::Relaxed) as usize % SHOWN.len();
        SHOWN[slot].store(shown_addr, Ordering::Release);
        SHOWN_XEFG_GEN[slot].store(0, Ordering::Release);
    }
    // SAFETY: the presenter holds a live texture.
    let desc = unsafe { shown.GetDesc() };
    let size = [desc.Width as u32, desc.Height];
    let format = crate::host::swap_format(desc.Format).map(|f| f.0);
    let first = take_copied(&mut lock(&HUD_SUBMITTED), shown_addr, size, format);
    if first.is_some() {
        HUD_COUNTS[HUD_TAGGED].fetch_add(1, Ordering::Relaxed);
    } else if wanted() {
        HUD_COUNTS[HUD_MISSING].fetch_add(1, Ordering::Relaxed);
    }
    report_counts();
    first.map(|c| (c.texture, c.lease))
}

/// XeFG-specific present consumer: selects the newest capture for `shown` in
/// the current XeFG generation, expires all other same-address records, and
/// separates positively proven UI-free frames from failed/ambiguous captures.
pub(crate) fn presented_for_xefg(shown: &ID3D12Resource) -> XefgHudless {
    let shown_addr = shown.as_raw() as usize;
    let generation = XEFG_GENERATION.load(Ordering::Acquire);
    let was_known = if let Some(i) = (0..SHOWN.len()).find(|&i| SHOWN[i].load(Ordering::Acquire) == shown_addr) {
        let prev_gen = SHOWN_XEFG_GEN[i].swap(generation, Ordering::AcqRel);
        prev_gen == generation
    } else {
        let slot = SHOWN_NEXT.fetch_add(1, Ordering::Relaxed) as usize % SHOWN.len();
        SHOWN[slot].store(shown_addr, Ordering::Release);
        SHOWN_XEFG_GEN[slot].store(generation, Ordering::Release);
        false
    };
    // SAFETY: the presenter holds a live texture.
    let desc = unsafe { shown.GetDesc() };
    let size = [desc.Width as u32, desc.Height];
    let format = crate::host::swap_format(desc.Format).map(|f| f.0);
    let (newest, had_same_addr) = {
        let mut submitted = lock(&HUD_SUBMITTED);
        if XEFG_GENERATION.load(Ordering::Acquire) != generation {
            (None, true)
        } else {
            take_copied_xefg(&mut submitted, generation, shown_addr, size, format)
        }
    };
    let target_obs: Vec<FrameObs> = {
        let mut obs = lock(&OBS_SUBMITTED);
        let mut matching = Vec::new();
        obs.retain(|o| {
            if o.target == shown_addr {
                matching.push(*o);
                false
            } else {
                true
            }
        });
        matching
    };
    let outcome = if let Some(c) = newest {
        HUD_COUNTS[HUD_TAGGED].fetch_add(1, Ordering::Relaxed);
        XefgHudless::Captured(c.texture, c.lease)
    } else if classify_missing_xefg(was_known, had_same_addr, &target_obs, generation) {
        XefgHudless::ConfirmedUiFree
    } else {
        if wanted() {
            HUD_COUNTS[HUD_MISSING].fetch_add(1, Ordering::Relaxed);
        }
        XefgHudless::Ambiguous
    };
    report_counts();
    outcome
}

fn report_counts() {
    static REPORT: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    let mut report = lock(&REPORT);
    let now = std::time::Instant::now();
    if report.is_none_or(|last| now.duration_since(last) >= std::time::Duration::from_secs(10)) {
        *report = Some(now);
        drop(report);
        let take = |n: usize| HUD_COUNTS[n].swap(0, Ordering::Relaxed);
        tracing::debug!(
            copies = take(HUD_COPIES),
            tagged = take(HUD_TAGGED),
            missing = take(HUD_MISSING),
            composites = take(HUD_COMPOSITES),
            again = take(HUD_AGAIN),
            others = take(HUD_OTHERS),
            busy = take(HUD_BUSY),
            "frame generation: hudless copies, last ten seconds"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hudless_wanted_matrix_and_resize_mismatch_rejection() {
        // Columns: XeFG off/manual, off/auto, on/manual, on/auto.
        let cases = [
            (false, 0, [false, false, true, false]),
            (false, 2, [true, true, true, true]),
            (true, 0, [false; 4]),
            (true, 2, [false; 4]),
        ];
        crate::xefg::check_hudless_modes(|owns, auto, wants| {
            for (off, generated, expected) in cases {
                for enabled in [false, true] {
                    let column = 2 * usize::from(owns && enabled) + usize::from(auto);
                    assert_eq!(wanted_with(off, generated, enabled && wants), expected[column]);
                }
            }
            for requested in [false, true] {
                let (bare, layered) = match (owns, auto, requested) {
                    (true, false, true) => ((true, false), (true, true)),
                    _ => ((false, false), (false, false)),
                };
                assert_eq!(crate::host::xefg_hudless_plan(owns, auto, requested, false), bare);
                assert_eq!(crate::host::xefg_hudless_plan(owns, auto, requested, true), layered);
            }
        });

        let hd = [1920, 1080];
        let qhd = [2560, 1440];
        let captured = |id, owner, target, size, lease| Copied { id, owner, target, size, format: 28, texture: target, lease };
        for (old, new) in [(hd, qhd), (qhd, hd)] {
            for (format, expected_legacy, expected_xefg) in [
                (Some(28), Some(2), Some(4)),
                (Some(29), None, None),
                (None, None, None),
            ] {
                // Legacy oldest-first fixture: takes id 2, preserves target 20 id 3.
                let mut legacy_q = vec![
                    captured(1, CaptureOwner::Legacy, 10, old, Arc::new(())),
                    captured(2, CaptureOwner::Legacy, 10, new, Arc::new(())),
                    captured(3, CaptureOwner::Legacy, 20, new, Arc::new(())),
                    captured(4, CaptureOwner::Legacy, 10, new, Arc::new(())),
                ];
                assert_eq!(take_copied(&mut legacy_q, 10, new, format).map(|c| c.id), expected_legacy);
                assert_eq!(legacy_q.len(), 1);
                assert_eq!(legacy_q[0].id, 3);

                // XeFG newest-first fixture: takes id 4, expires 1 & 2, preserves target 20 id 3.
                let gen7 = CaptureOwner::XeFg { generation: 7 };
                let mut xefg_q = vec![
                    captured(1, gen7, 10, old, Arc::new(())),
                    captured(2, gen7, 10, new, Arc::new(())),
                    captured(3, gen7, 20, new, Arc::new(())),
                    captured(4, gen7, 10, new, Arc::new(())),
                ];
                let (win, had_same) = take_copied_xefg(&mut xefg_q, 7, 10, new, format);
                assert!(had_same);
                assert_eq!(win.map(|c| c.id), expected_xefg);
                assert_eq!(xefg_q.len(), 1);
                assert_eq!(xefg_q[0].id, 3);
            }
        }

        // Out-of-order record IDs (submission order wins via rposition, not numeric id)
        // and stale generations are rejected while expiring same-address entries.
        let gen5 = CaptureOwner::XeFg { generation: 5 };
        let gen6 = CaptureOwner::XeFg { generation: 6 };
        let mut ooo = vec![
            captured(99, gen6, 10, hd, Arc::new(())),
            captured(12, gen6, 10, hd, Arc::new(())),
            captured(50, gen5, 10, hd, Arc::new(())),
            captured(7, gen6, 20, hd, Arc::new(())),
        ];
        let (win, _) = take_copied_xefg(&mut ooo, 6, 10, hd, Some(28));
        assert_eq!(win.map(|c| c.id), Some(12), "newest submitted matching gen6 record wins even with smaller id");
        assert_eq!(ooo.len(), 1);
        assert_eq!(ooo[0].id, 7);

        // Stale generation only -> None, same-address expired.
        let mut stale = vec![
            captured(1, gen5, 10, hd, Arc::new(())),
            captured(2, gen5, 20, hd, Arc::new(())),
        ];
        let (win, had_same) = take_copied_xefg(&mut stale, 6, 10, hd, Some(28));
        assert!(had_same);
        assert!(win.is_none());
        assert_eq!(stale.len(), 1);
        assert_eq!(stale[0].id, 2);

        // Overlapping submission/resize + owner handoff: generation bump drains only outgoing
        // XeFG records while preserving Legacy records and preventing late stale submission.
        let mut leases = std::array::from_fn(|_| Weak::new());
        let pending = Mutex::new(Vec::new());
        let submitted = Mutex::new(Vec::new());
        for i in 0..RING_SLOTS {
            let (_, lease) = acquire_lease_slot(&mut leases, i).unwrap();
            let owner = if i == 5 { CaptureOwner::Legacy } else { gen5 };
            let queue = if i == 0 { &pending } else { &submitted };
            lock(queue).push(captured(i as u64 + 1, owner, i, hd, lease));
        }
        let list_hold = lock(&pending)[0].lease.clone();
        assert!(acquire_lease_slot(&mut leases, 0).is_none());
        retain_generation_captures(&pending, &submitted, 6);
        assert!(lock(&pending).is_empty());
        assert_eq!(lock(&submitted).len(), 1, "Legacy owner capture survives XeFG generation drain");
        assert_eq!(lock(&submitted)[0].owner, CaptureOwner::Legacy);
        // Delayed submission from outgoing gen5 cannot repopulate submitted under gen6.
        let (_, late_lease) = acquire_lease_slot(&mut leases, 1).unwrap();
        push_submitted_entry(&mut lock(&submitted), captured(77, gen5, 10, hd, late_lease), 6, true);
        assert_eq!(lock(&submitted).len(), 1);
        // Owner handoff: Legacy take_copied ignores XeFG-owned entries.
        let (_, handoff_lease) = acquire_lease_slot(&mut leases, 2).unwrap();
        push_submitted_entry(&mut lock(&submitted), captured(88, gen6, 5, hd, handoff_lease), 6, true);
        assert_eq!(take_copied(&mut lock(&submitted), 5, hd, Some(28)).map(|c| c.id), Some(6));
        assert!(lock(&submitted).is_empty());
        assert_eq!(leases[0].strong_count(), 1);
        drop(list_hold);
        assert!(leases.iter().all(|lease| lease.upgrade().is_none()));
    }

    #[test]
    fn xefg_missing_capture_requires_positive_ui_free_evidence() {
        let generation = 11;
        let clean = FrameObs {
            id: 1,
            owner: CaptureOwner::XeFg { generation },
            target: 0x1000,
            scene_draws: 1,
            tainted: false,
        };
        // Proven UI-free: already known in gen, no mismatch capture, exactly 1 untainted scene draw.
        assert!(classify_missing_xefg(true, false, &[clean], generation));
        // First frame (not yet known in gen): ambiguous.
        assert!(!classify_missing_xefg(false, false, &[clean], generation));
        // Missing capture with zero draw observations (never infer solely from absence): ambiguous.
        assert!(!classify_missing_xefg(true, false, &[], generation));
        // Mismatched / expired same-address capture: ambiguous.
        assert!(!classify_missing_xefg(true, true, &[clean], generation));
        // Tainted (composite seen / busy ring / failed copy): ambiguous.
        let tainted = FrameObs { tainted: true, ..clean };
        assert!(!classify_missing_xefg(true, false, &[tainted], generation));
        // Extra unknown draw (>1 scene draw): ambiguous.
        let extra = FrameObs { scene_draws: 2, ..clean };
        assert!(!classify_missing_xefg(true, false, &[extra], generation));
        // Stale generation observation: ambiguous.
        let stale = FrameObs { owner: CaptureOwner::XeFg { generation: generation - 1 }, ..clean };
        assert!(!classify_missing_xefg(true, false, &[stale], generation));
    }

    #[test]
    fn six_slot_lease_blocks_gpu_war_and_reuses_after_all_leases_drop() {
        let mut leases: [Weak<()>; RING_SLOTS] = std::array::from_fn(|_| Weak::new());
        let mut list_holds: Vec<Option<Arc<()>>> = Vec::new();
        let mut fg_retires: Vec<Option<Arc<()>>> = Vec::new();

        // Fill all 6 ring slots; each slot is held by both the recording HostList
        // and the frame-generation command list retirement queue.
        for i in 0..RING_SLOTS {
            let (slot, lease) = acquire_lease_slot(&mut leases, i).expect("free slot");
            assert_eq!(slot, i);
            list_holds.push(Some(lease.clone()));
            fg_retires.push(Some(lease));
        }

        // All 6 slots are leased: a 7th acquisition must fail cleanly.
        assert!(acquire_lease_slot(&mut leases, 0).is_none());

        // Dropping only the recording HostList lease on slot 0 while FG is still
        // reading it must keep slot 0 unavailable (prevents GPU WAR ghosting).
        list_holds[0] = None;
        assert!(acquire_lease_slot(&mut leases, 0).is_none());

        // Dropping only the FG-retire lease on slot 1 while the title list is
        // still in flight must also keep slot 1 unavailable.
        fg_retires[1] = None;
        assert!(acquire_lease_slot(&mut leases, 0).is_none());

        // Once the FG list retires on slot 0, both Arcs are gone and slot 0 is
        // immediately selectable again.
        fg_retires[0] = None;
        let (reused, fresh) = acquire_lease_slot(&mut leases, 3).expect("slot 0 freed");
        assert_eq!(reused, 0);
        assert_eq!(Arc::strong_count(&fresh), 1);
        assert_eq!(leases[0].strong_count(), 1);
        assert!(acquire_lease_slot(&mut leases, 0).is_none());
    }

    #[test]
    fn discard_releases_unsubmitted_pending_lease() {
        let mut leases: [Weak<()>; RING_SLOTS] = std::array::from_fn(|_| Weak::new());
        let mut pending: Vec<Copied<usize>> = Vec::new();
        let mut list_holds: Vec<Option<Arc<()>>> = Vec::new();

        for i in 0..RING_SLOTS {
            let id = (i + 1) as u64;
            let (slot, lease) = acquire_lease_slot(&mut leases, i).expect("free slot");
            assert_eq!(slot, i);
            list_holds.push(Some(lease.clone()));
            pending.push(Copied {
                id,
                owner: CaptureOwner::Legacy,
                target: 0x1000,
                size: [1920, 1080],
                format: 28,
                texture: slot,
                lease,
            });
        }
        assert!(acquire_lease_slot(&mut leases, 0).is_none());

        // `id == 0` (already submitted/taken) is a no-op.
        assert!(!discard_pending(&mut pending, 0));
        assert_eq!(pending.len(), RING_SLOTS);

        // Simulate `HostList::clear()` on unsubmitted list #3: `deferred.clear()`
        // drops the list hold and `hudless::discard(3)` removes the pending copy.
        list_holds[2] = None;
        assert!(acquire_lease_slot(&mut leases, 0).is_none(), "pending copy still holds lease");
        assert!(discard_pending(&mut pending, 3));
        assert!(!discard_pending(&mut pending, 3), "second discard is a no-op");

        let (reused, _fresh) = acquire_lease_slot(&mut leases, 0).expect("discarded slot freed");
        assert_eq!(reused, 2);
        assert_eq!(pending.len(), RING_SLOTS - 1);
    }
}
