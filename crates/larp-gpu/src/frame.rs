//! Frame pacing: the title sets a frame interval and waits for each frame
//! to begin. Ours is a clock started by the first interval set, ticking
//! once per interval; the token is the frame number. Each event kind
//! (origin, vblank, flip) happens once per tick, so two waits for the same
//! kind never end on the same tick: the title polls the origin
//! with "token on time-out" (starting its next frame at once) and is paced
//! by a blocking wait for the flip before each present.
//!
//! shortcut: event offsets are ignored (every event is at the tick); tie
//! the clock to presentation if a title paces by them.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::object::{HRESULT, S_FALSE, S_OK, This};

/// What a wait returns when its time is up first.
const TIMEOUT: HRESULT = S_FALSE;
/// The frame-origin event: the one that starts frames and makes tokens.
const ORIGIN: u32 = 0;
/// The flip event: paces presents before submission.
const FLIP: u32 = 2;
/// Make the frame's token even if the wait times out (the title starts the
/// frame early).
const TOKEN_ON_TIMEOUT: u32 = 2;
const SIXTIETH: Duration = Duration::from_micros(16_667);
/// Short spin tail after a high-resolution waitable timer wake to absorb OS
/// scheduling wobble on blocking frame-pace waits.
const TIMER_SPIN_TAIL: Duration = Duration::from_micros(600);
/// Wider spin tail when falling back to coarse `std::thread::sleep`.
const FALLBACK_SPIN_TAIL: Duration = Duration::from_micros(1_500);

#[derive(Clone, Copy)]
struct KindClock {
    start: Instant,
    /// The tick number at `start` (ticks go on across interval changes and rebases).
    first: u64,
    /// The last tick a blocking wait for this kind claimed.
    last: u64,
}

struct ClockState {
    interval: Duration,
    /// Per event kind: 0 = ORIGIN, 1 = VBLANK, 2 = FLIP (and later kinds clamped to 2).
    kinds: [KindClock; 3],
}

impl ClockState {
    fn new(now: Instant, interval: Duration) -> Self {
        let kind = KindClock {
            start: now,
            first: 0,
            last: 0,
        };
        Self {
            interval,
            kinds: [kind; 3],
        }
    }

    fn kind_index(kind: u32) -> usize {
        (kind as usize).min(2)
    }

    /// A new interval starts from `now`, keeping each kind's tick counter monotonic.
    fn restart(&mut self, now: Instant, interval: Duration) {
        self.interval = interval;
        for k in &mut self.kinds {
            k.start = now;
            k.first = k.last;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn plan_wait(
        &mut self,
        kind: u32,
        now: Instant,
        limit: Duration,
        even: bool,
        cap: u32,
        asked: Duration,
        standalone_xell: bool,
        occluded_or_iconic: bool,
        vsync_owns: bool,
    ) -> WaitPlan {
        let interval = self.interval;
        let is_poll = limit < interval;
        let k = &mut self.kinds[Self::kind_index(kind)];
        let elapsed_ns = now.saturating_duration_since(k.start).as_nanos();
        let period_ns = interval.as_nanos().max(1);
        let next = (k.first + (elapsed_ns / period_ns) as u64 + 1).max(k.last + 1);
        let at_ns = u128::from(next - k.first) * period_ns;
        let rem_ns = at_ns.saturating_sub(elapsed_ns);
        let remaining = Duration::new(
            (rem_ns / 1_000_000_000) as u64,
            (rem_ns % 1_000_000_000) as u32,
        );

        if should_yield_flip(
            kind,
            is_poll,
            standalone_xell,
            cap,
            asked,
            occluded_or_iconic,
            vsync_owns,
        ) {
            let tick = next;
            k.start = now;
            k.first = tick;
            k.last = tick;
            return WaitPlan {
                tick,
                wait: Duration::ZERO,
                deadline: now,
                is_poll,
                hr: S_OK,
            };
        }

        // Branch 1 — Late blocking wait: an event tick already elapsed since the last
        // wait for this kind. Return immediately, and under even pacing (default ON)
        // rebase this kind's grid to `now` so the following frame gets a full interval
        // instead of a catch-up burst.
        if !is_poll && next > k.last + 1 && limit >= remaining {
            let tick = next - 1;
            k.last = tick;
            if even {
                k.start = now;
                k.first = tick;
            }
            return WaitPlan {
                tick,
                wait: Duration::ZERO,
                deadline: now,
                is_poll,
                hr: S_OK,
            };
        }

        // Branch 2 — Timeout: caller's limit expires before the next tick; leave `k.last` unchanged.
        if remaining > limit {
            return WaitPlan {
                tick: next,
                wait: limit,
                deadline: now + limit,
                is_poll,
                hr: TIMEOUT,
            };
        }

        // Branch 3 — On-time wait: atomically claim `next` on the zero-drift monotonic grid.
        let tick = next;
        k.last = tick;
        let at = Duration::new(
            (at_ns / 1_000_000_000) as u64,
            (at_ns % 1_000_000_000) as u32,
        );
        WaitPlan {
            tick,
            wait: remaining,
            deadline: k.start + at,
            is_poll,
            hr: S_OK,
        }
    }
}

struct WaitPlan {
    #[cfg_attr(not(any(test, feature = "diagnostics")), allow(dead_code))]
    tick: u64,
    wait: Duration,
    deadline: Instant,
    is_poll: bool,
    hr: HRESULT,
}

static CLOCK: Mutex<Option<ClockState>> = Mutex::new(None);
static FRAME: AtomicU64 = AtomicU64::new(0);

/// Pure parser for `LARP_EVEN_PACING`: default ON; opt-out ONLY on trimmed ASCII
/// case-insensitive `"0"`, `"off"`, `"false"`, or `"no"`.
fn even_pacing_for(val: Option<&str>) -> bool {
    match val.map(str::trim) {
        Some(v)
            if v.eq_ignore_ascii_case("0")
                || v.eq_ignore_ascii_case("off")
                || v.eq_ignore_ascii_case("false")
                || v.eq_ignore_ascii_case("no") =>
        {
            false
        }
        _ => true,
    }
}

/// `LARP_EVEN_PACING`: default ON — late blocking waits rebase their per-kind
/// grid to `now` so the next frame never rushes to catch up. Set `0`/`off`/`false`/`no`
/// to opt out.
fn even_pacing() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let raw = std::env::var("LARP_EVEN_PACING").ok();
        let on = even_pacing_for(raw.as_deref());
        if on {
            tracing::info!("frame pacing: even (default ON; late frames rebase per-kind grid to prevent catch-up bursts)");
        } else {
            tracing::info!("frame pacing: even disabled via LARP_EVEN_PACING");
        }
        on
    })
}

/// Pure anti-double-sleep predicate for blocking `FLIP` waits.
/// Yields `FLIP` when:
/// - Host VSync owns the cadence (`vsync_owns`), or
/// - Standalone XeLL owns uncapped native VRR pacing (`cap == 0`, title asking `<= 60 Hz`,
///   and window neither occluded nor minimized).
fn should_yield_flip(
    kind: u32,
    is_poll: bool,
    standalone_xell: bool,
    cap: u32,
    asked: Duration,
    occluded_or_iconic: bool,
    vsync_owns: bool,
) -> bool {
    if kind != FLIP || is_poll {
        return false;
    }
    if vsync_owns {
        return true;
    }
    standalone_xell && cap == 0 && asked <= SIXTIETH && !occluded_or_iconic
}

fn clock() -> std::sync::MutexGuard<'static, Option<ClockState>> {
    CLOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// The title's frame-rate cap as its settings last had it, in frames a
/// second (0: none seen, or no cap), and the interval the title last asked
/// for. Both are read and written only with the clock locked, so that a
/// change of one is never overwritten by what was computed before it.
static CAP: AtomicU32 = AtomicU32::new(0);
static ASKED_NS: AtomicU64 = AtomicU64::new(SIXTIETH.as_nanos() as u64);

/// The interval to pace by: the cap's where there is one, else `asked`.
/// After a change of the cap in a run, the title goes on asking for the
/// interval it had (#3556). The title asks for a 60 Hz clock whatever its
/// cap, so a cap above 60 (120, 240, or `LARP_FRAME_RATE` up to 1000) is
/// what makes those rates take effect; under such a cap a longer interval
/// the title asks for, such as a 30 Hz sequence, is kept (as the release
/// line's `selected_interval` did).
fn paced(asked: Duration, cap: u32) -> Duration {
    match cap {
        0 => asked,
        61.. if asked > SIXTIETH => asked,
        fps => Duration::from_nanos(1_000_000_000 / u64::from(fps)),
    }
}

/// [`paced`] with what is kept; the caller holds the clock's lock.
fn current_interval() -> Duration {
    let asked = Duration::from_nanos(ASKED_NS.load(Ordering::Relaxed));
    paced(asked, CAP.load(Ordering::Relaxed))
}

/// The title's settings are about to be applied with this cap.
pub fn set_cap(fps: u32) {
    let mut clock = clock();
    if CAP.swap(fps, Ordering::Relaxed) == fps {
        return;
    }
    if let Some(c) = clock.as_mut() {
        let interval = current_interval();
        tracing::info!(?interval, "frame interval: the title's new cap");
        c.restart(Instant::now(), interval);
    }
}

/// Device method: a frame every `length` microseconds. The period is how
/// many intervals a frame may take to reach the display (pipeline depth),
/// not part of the rate.
pub(crate) extern "system" fn set_interval(
    _: This,
    _output: This,
    length: u32,
    _period: u32,
    _flags: u32,
) -> HRESULT {
    let interval = match length {
        0 => SIXTIETH,
        us => Duration::from_micros(u64::from(us)),
    };
    tracing::info!(?interval, "frame interval: asked by the title");
    let now = Instant::now();
    let mut clock = clock();
    ASKED_NS.store(interval.as_nanos() as u64, Ordering::Relaxed);
    let interval = current_interval();
    let c = clock.get_or_insert_with(|| ClockState::new(now, interval));
    c.restart(now, interval);
    S_OK
}

/// Device method: events are scheduled at every tick.
pub(crate) extern "system" fn schedule(
    _: This,
    _kind: u32,
    _offset: u32,
    _list: *const u8,
    _flags: u32,
) -> HRESULT {
    S_OK
}

/// Frames begun so far (frame waits that ended).
pub fn current() -> u64 {
    FRAME.load(Ordering::Relaxed)
}

/// Computes `(relative_due_100ns, wait_timeout_ms)` for Win32 `SetWaitableTimer` +
/// `WaitForSingleObject`: strictly negative non-zero 100 ns due time (using
/// `div_ceil(100)`) and finite `ms + 50` timeout backstop (never `INFINITE` / `u32::MAX`).
fn timer_request(coarse: Duration) -> Option<(i64, u32)> {
    let ticks = i64::try_from(coarse.as_nanos().div_ceil(100)).ok()?;
    let timeout_ms = u32::try_from(coarse.as_millis()).ok()?.checked_add(50)?;
    (ticks != 0 && timeout_ms != u32::MAX).then_some((-ticks, timeout_ms))
}

/// Sleeps for `coarse` via a per-thread `CREATE_WAITABLE_TIMER_HIGH_RESOLUTION`
/// handle with minimal access rights and a finite wait backstop.
#[cfg(windows)]
fn sleep_timer(coarse: Duration) -> bool {
    use std::sync::atomic::AtomicBool;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{
        CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW,
        SYNCHRONIZATION_SYNCHRONIZE, SetWaitableTimer, TIMER_MODIFY_STATE, WaitForSingleObject,
    };
    let Some((due, timeout_ms)) = timer_request(coarse) else {
        return false;
    };
    struct Timer(HANDLE);
    impl Drop for Timer {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: owned waitable timer handle created on this thread.
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }
    thread_local! {
        static TIMER: Option<Timer> = {
            // SAFETY: null security/name, auto-reset high-resolution timer, minimal access mask.
            let h = unsafe {
                CreateWaitableTimerExW(
                    std::ptr::null(),
                    std::ptr::null(),
                    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                    TIMER_MODIFY_STATE | SYNCHRONIZATION_SYNCHRONIZE,
                )
            };
            (!h.is_null()).then_some(Timer(h))
        };
    }
    static WARNED: AtomicBool = AtomicBool::new(false);
    TIMER.with(|t| {
        let Some(timer) = t.as_ref() else { return false };
        // SAFETY: valid timer handle and stack due time; no APC routine.
        let ok = unsafe { SetWaitableTimer(timer.0, &due, 0, None, std::ptr::null(), 0) };
        if ok == 0 {
            if !WARNED.swap(true, Ordering::Relaxed) {
                tracing::warn!("frame pacing: SetWaitableTimer failed, falling back to thread::sleep");
            }
            return false;
        }
        // SAFETY: valid timer handle with finite timeout backstop.
        let res = unsafe { WaitForSingleObject(timer.0, timeout_ms) };
        if res != WAIT_OBJECT_0 {
            if !WARNED.swap(true, Ordering::Relaxed) {
                tracing::warn!(
                    res,
                    timeout_ms,
                    "frame pacing: high-res waitable timer returned unexpected status, falling back to thread::sleep"
                );
            }
            return false;
        }
        true
    })
}

/// Sleeps until `deadline`. Polls (`!spin_tail`) use the waitable timer or
/// `std::thread::sleep` directly with zero spin loop. Blocking pace waits
/// (`spin_tail`) sleep coarsely until `deadline - TIMER_SPIN_TAIL` (or
/// `FALLBACK_SPIN_TAIL` on timer fallback) and finish with a short QPC spin.
fn pace_sleep_until(deadline: Instant, spin_tail: bool) {
    let now = Instant::now();
    let rem = deadline.saturating_duration_since(now);
    if rem.is_zero() {
        return;
    }
    if !spin_tail {
        #[cfg(windows)]
        {
            if sleep_timer(rem) {
                return;
            }
            let rem = deadline.saturating_duration_since(Instant::now());
            if !rem.is_zero() {
                std::thread::sleep(rem);
            }
        }
        #[cfg(not(windows))]
        {
            std::thread::sleep(rem);
        }
        return;
    }
    #[cfg(windows)]
    {
        let timer_ok = if rem > TIMER_SPIN_TAIL {
            sleep_timer(rem - TIMER_SPIN_TAIL)
        } else {
            true
        };
        if !timer_ok {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem > FALLBACK_SPIN_TAIL {
                std::thread::sleep(rem - FALLBACK_SPIN_TAIL);
            }
        }
    }
    #[cfg(not(windows))]
    {
        if rem > FALLBACK_SPIN_TAIL {
            std::thread::sleep(rem - FALLBACK_SPIN_TAIL);
        }
    }
    while Instant::now() < deadline {
        std::hint::spin_loop();
    }
}

/// Device method: blocks until the next tick (or the time-out); an origin
/// wait then hands out the new frame's token. Other events keep the token
/// the title passes. Ticks are absolute (start plus whole intervals), so
/// lateness never accumulates on on-time frames, while late blocking waits
/// rebase their per-kind grid under even pacing to avoid catch-up bursts.
pub(crate) extern "system" fn wait(
    _: This,
    kind: u32,
    timeout_ms: u32,
    _list: *const u8,
    flags: u32,
    token: *mut u64,
) -> HRESULT {
    larp_tracy::title_thread_name("title: waits for frame events");
    let _zones = crate::submitzones::enter(crate::submitzones::Place::FrameWait);
    let origin = kind == ORIGIN;
    let limit = Duration::from_millis(u64::from(timeout_ms));
    let standalone_xell = kind == FLIP && crate::xefg::standalone_active();
    let occluded_or_iconic = kind == FLIP && crate::host::present_occluded_or_iconic();
    let even = even_pacing();
    let plan = {
        let now = Instant::now();
        let mut guard = clock();
        let cap = CAP.load(Ordering::Relaxed);
        let asked = Duration::from_nanos(ASKED_NS.load(Ordering::Relaxed));
        let c = guard.get_or_insert_with(|| ClockState::new(now, paced(asked, cap)));
        let vsync_owns = kind == FLIP && crate::host::vsync_owns_flip(c.interval);
        c.plan_wait(
            kind,
            now,
            limit,
            even,
            cap,
            asked,
            standalone_xell,
            occluded_or_iconic,
            vsync_owns,
        )
    };
    // `CLOCK` lock is released before sleeping or invoking origin token hooks.
    let _timed = crate::framewaits::call(if plan.is_poll {
        crate::framewaits::Call::EventPoll
    } else {
        crate::framewaits::Call::EventWait
    });
    let slept_us = plan.wait.min(limit).as_micros() as u64;
    crate::framewaits::slept(slept_us);
    if !plan.wait.is_zero() {
        pace_sleep_until(plan.deadline, !plan.is_poll);
    }
    #[cfg(feature = "diagnostics")]
    {
        use crate::copystat::{C, add};
        add(C::PaceWaits, 1);
        add(C::PaceUs, slept_us);
    }
    // A frame begun on a time-out takes no tick: its flip still does.
    if origin && (plan.hr == S_OK || flags & TOKEN_ON_TIMEOUT != 0) {
        // Tokens count frames (consecutive), not ticks.
        let frame = FRAME.fetch_add(1, Ordering::Relaxed) + 1;
        // The title's frame as it begins one: the origin event's new token.
        larp_tracy::frame_mark_named!("title frame (origin event)");
        crate::host::tick();
        crate::stall::start();
        crate::reflex::submit_begin();
        crate::xefg::render_submit_start();
        if !token.is_null() {
            // SAFETY: checked non-null; the title passes its token.
            unsafe { token.write(frame) };
        }
    }
    #[cfg(feature = "diagnostics")]
    tracing::trace!(
        kind,
        timeout_ms,
        flags,
        hr = plan.hr,
        tick = plan.tick,
        wait_us = plan.wait.as_micros() as u64,
        frame = current(),
        "frame wait: returned"
    );
    plan.hr
}

/// Device method: no statistics are kept, so none are returned.
pub(crate) extern "system" fn statistics(
    _: This,
    _token: u64,
    _kinds: u32,
    count: *mut u32,
    _out: *mut u8,
) -> HRESULT {
    if !count.is_null() {
        // SAFETY: checked non-null.
        unsafe { count.write(0) };
    }
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cap_paces_in_place_of_a_stale_interval() {
        let sixtieth = SIXTIETH;
        assert_eq!(paced(sixtieth, 30), Duration::from_nanos(33_333_333));
        assert_eq!(paced(sixtieth, 40), Duration::from_millis(25));
        // No cap seen: the title's own.
        assert_eq!(paced(sixtieth, 0), sixtieth);
        // A cap above 60 takes effect over the title's 60 Hz clock, and a
        // longer interval the title asks for under it is kept.
        assert_eq!(paced(sixtieth, 120), Duration::from_nanos(8_333_333));
        assert_eq!(
            paced(Duration::from_micros(33_333), 240),
            Duration::from_micros(33_333)
        );
    }

    #[test]
    fn the_clock_keeps_to_the_cap_and_to_the_title_without_one() {
        let interval = || clock().as_ref().map(|c| c.interval);
        // A cap seen before the clock is made by a wait.
        set_cap(40);
        {
            let now = Instant::now();
            let mut guard = clock();
            guard.get_or_insert_with(|| ClockState::new(now, current_interval()));
        }
        assert_eq!(interval(), Some(Duration::from_millis(25)));
        // The title asking for another interval does not undo it.
        set_interval(std::ptr::null_mut(), std::ptr::null_mut(), 33_333, 0, 0);
        assert_eq!(interval(), Some(Duration::from_millis(25)));
        // The cap taken away: the title's last interval again.
        set_cap(0);
        assert_eq!(interval(), Some(Duration::from_micros(33_333)));
        *clock() = None;
        ASKED_NS.store(SIXTIETH.as_nanos() as u64, Ordering::Relaxed);
    }

    #[test]
    fn timer_request_uses_nonzero_negative_due_time_and_finite_backstop() {
        assert_eq!(timer_request(Duration::ZERO), None);
        // Sub-100 ns rounds up via div_ceil(100) so due time is never 0.
        assert_eq!(timer_request(Duration::from_nanos(1)), Some((-1, 50)));
        assert_eq!(timer_request(Duration::from_nanos(99)), Some((-1, 50)));
        assert_eq!(timer_request(Duration::from_nanos(100)), Some((-1, 50)));
        assert_eq!(timer_request(Duration::from_nanos(101)), Some((-2, 50)));
        assert_eq!(
            timer_request(Duration::from_micros(16_067)),
            Some((-160_670, 66))
        );
        // Finite backstop: u32::MAX (INFINITE) and overflow are rejected.
        assert_eq!(
            timer_request(Duration::from_millis(u64::from(u32::MAX - 50))),
            None
        );
        assert_eq!(
            timer_request(Duration::from_millis(u64::from(u32::MAX - 51)))
                .map(|(due, ms)| (due < 0, ms)),
            Some((true, u32::MAX - 1))
        );
        assert_eq!(timer_request(Duration::MAX), None);
    }

    #[test]
    fn even_pacing_for_defaults_on_and_honors_explicit_opt_outs() {
        assert!(even_pacing_for(None));
        assert!(even_pacing_for(Some("")));
        assert!(even_pacing_for(Some("1")));
        assert!(even_pacing_for(Some("on")));
        assert!(even_pacing_for(Some("true")));
        assert!(even_pacing_for(Some("yes")));
        for opt_out in [
            "0", " 0 ", "off", "OFF", " Off ", "false", "FALSE", "no", "NO", " No\t",
        ] {
            assert!(
                !even_pacing_for(Some(opt_out)),
                "expected opt-out for {opt_out:?}"
            );
        }
    }

    #[test]
    fn late_blocking_wait_rebases_per_kind_eliminating_catch_up_on_origin_and_flip() {
        let interval = Duration::from_nanos(33_333_333);
        let limit = Duration::from_millis(100);
        for kind in [ORIGIN, FLIP] {
            let t0 = Instant::now();
            let mut even_clock = ClockState::new(t0, interval);
            let mut legacy_clock = ClockState::new(t0, interval);

            // Frame 1 on-time at +10 ms -> sleeps until +33.333 ms (tick 1).
            let t1 = t0 + Duration::from_millis(10);
            let p1 = even_clock.plan_wait(kind, t1, limit, true, 30, SIXTIETH, false, false, false);
            assert_eq!(p1.hr, S_OK);
            assert_eq!(p1.tick, 1);
            assert_eq!(p1.deadline, t0 + interval);
            let _ = legacy_clock.plan_wait(kind, t1, limit, false, 30, SIXTIETH, false, false, false);

            // Frame 2 hitches 45 ms past tick 1 -> arrives at t0 + 78.333 ms.
            let t2 = t0 + interval + Duration::from_millis(45);
            let p2_even =
                even_clock.plan_wait(kind, t2, limit, true, 30, SIXTIETH, false, false, false);
            assert_eq!(p2_even.hr, S_OK);
            assert_eq!(p2_even.tick, 2);
            assert_eq!(p2_even.wait, Duration::ZERO);
            assert_eq!(p2_even.deadline, t2);
            let p2_legacy =
                legacy_clock.plan_wait(kind, t2, limit, false, 30, SIXTIETH, false, false, false);
            assert_eq!(p2_legacy.hr, S_OK);
            assert_eq!(p2_legacy.wait, Duration::ZERO);

            // Frame 3 finishes fast (10 ms after Frame 2).
            let t3 = t2 + Duration::from_millis(10);
            let p3_even =
                even_clock.plan_wait(kind, t3, limit, true, 30, SIXTIETH, false, false, false);
            assert_eq!(p3_even.hr, S_OK);
            assert_eq!(p3_even.tick, 3);
            // Even pacing gives a full 33.333 ms interval from Frame 2 (waits 23.333 ms).
            assert_eq!(p3_even.deadline, t2 + interval);
            assert_eq!(p3_even.wait, interval - Duration::from_millis(10));

            // Without even pacing, Frame 3 catches up to t0 + 3 * interval (~11.667 ms wait).
            let p3_legacy =
                legacy_clock.plan_wait(kind, t3, limit, false, 30, SIXTIETH, false, false, false);
            assert_eq!(p3_legacy.hr, S_OK);
            assert_eq!(p3_legacy.deadline, t0 + interval * 3);
            assert!(p3_legacy.wait < Duration::from_millis(12));

            // Rebasing one kind must not disturb the other kind's grid.
            let other = if kind == ORIGIN { FLIP } else { ORIGIN };
            assert_eq!(even_clock.kinds[ClockState::kind_index(other)].start, t0);
            assert_eq!(even_clock.kinds[ClockState::kind_index(other)].last, 0);
        }
    }

    #[test]
    fn on_time_blocking_waits_stay_on_zero_drift_monotonic_grid() {
        let interval = Duration::from_millis(25);
        let limit = Duration::from_millis(100);
        let t0 = Instant::now();
        let mut state = ClockState::new(t0, interval);

        // Simulate varying CPU render times + slight wake overshoot on each frame.
        let arrivals = [
            Duration::from_millis(10),
            Duration::from_micros(35_400),
            Duration::from_micros(59_700),
            Duration::from_micros(86_200),
            Duration::from_micros(110_100),
        ];
        for (i, offset) in arrivals.into_iter().enumerate() {
            let expected_tick = (i as u64) + 1;
            let p = state.plan_wait(
                FLIP,
                t0 + offset,
                limit,
                true,
                40,
                SIXTIETH,
                false,
                false,
                false,
            );
            assert_eq!(p.hr, S_OK);
            assert_eq!(p.tick, expected_tick);
            assert_eq!(p.deadline, t0 + interval * (expected_tick as u32));
            assert_eq!(state.kinds[ClockState::kind_index(FLIP)].start, t0);
        }
    }

    #[test]
    fn timeout_leaves_last_tick_unchanged() {
        let interval = Duration::from_millis(25);
        let t0 = Instant::now();
        let mut state = ClockState::new(t0, interval);

        // Poll with 0 ms timeout times out without advancing `last`.
        let p0 = state.plan_wait(
            ORIGIN,
            t0 + Duration::from_millis(5),
            Duration::ZERO,
            true,
            40,
            SIXTIETH,
            false,
            false,
            false,
        );
        assert_eq!(p0.hr, TIMEOUT);
        assert!(p0.is_poll);
        assert_eq!(p0.wait, Duration::ZERO);
        assert_eq!(state.kinds[ClockState::kind_index(ORIGIN)].last, 0);

        // Short timed poll (< remaining) also leaves `last` unchanged.
        let t1 = t0 + Duration::from_millis(10);
        let p1 = state.plan_wait(
            ORIGIN,
            t1,
            Duration::from_millis(5),
            true,
            40,
            SIXTIETH,
            false,
            false,
            false,
        );
        assert_eq!(p1.hr, TIMEOUT);
        assert!(p1.is_poll);
        assert_eq!(p1.wait, Duration::from_millis(5));
        assert_eq!(p1.deadline, t1 + Duration::from_millis(5));
        assert_eq!(state.kinds[ClockState::kind_index(ORIGIN)].last, 0);

        // Subsequent blocking wait still claims tick 1.
        let p2 = state.plan_wait(
            ORIGIN,
            t0 + Duration::from_millis(16),
            Duration::from_millis(100),
            true,
            40,
            SIXTIETH,
            false,
            false,
            false,
        );
        assert_eq!(p2.hr, S_OK);
        assert_eq!(p2.tick, 1);
        assert_eq!(state.kinds[ClockState::kind_index(ORIGIN)].last, 1);
    }

    #[test]
    fn should_yield_flip_matrix_and_rebase() {
        let thirty_hz = Duration::from_micros(33_333);

        // Uncapped standalone XeLL yields 60 Hz FLIP when visible.
        assert!(should_yield_flip(
            FLIP, false, true, 0, SIXTIETH, false, false
        ));
        // Keeps 30 Hz title cutscenes (> SIXTIETH).
        assert!(!should_yield_flip(
            FLIP, false, true, 0, thirty_hz, false, false
        ));
        // Keeps occluded / minimized 60 Hz throttle.
        assert!(!should_yield_flip(
            FLIP, false, true, 0, SIXTIETH, true, false
        ));
        // Keeps explicit user caps (30, 60, 120).
        for cap in [30, 60, 120] {
            assert!(!should_yield_flip(
                FLIP, false, true, cap, SIXTIETH, false, false
            ));
        }
        // Polls and non-FLIP kinds never yield.
        assert!(!should_yield_flip(
            FLIP, true, true, 0, SIXTIETH, false, false
        ));
        assert!(!should_yield_flip(
            ORIGIN, false, true, 0, SIXTIETH, false, false
        ));

        // Host VSync yields FLIP only on non-poll waits (regardless of cap/cutscene).
        assert!(should_yield_flip(
            FLIP, false, false, 30, thirty_hz, false, true
        ));
        assert!(!should_yield_flip(
            FLIP, true, false, 30, thirty_hz, false, true
        ));
        assert!(!should_yield_flip(
            ORIGIN, false, false, 30, thirty_hz, false, true
        ));
        assert!(!should_yield_flip(
            1, false, false, 30, thirty_hz, false, true
        ));

        // Verify plan_wait rebases cleanly on yield.
        let t0 = Instant::now();
        let mut state = ClockState::new(t0, SIXTIETH);
        let t_yield = t0 + Duration::from_millis(40);
        let py = state.plan_wait(
            FLIP,
            t_yield,
            Duration::from_millis(100),
            true,
            0,
            SIXTIETH,
            true,
            false,
            false,
        );
        assert_eq!(py.hr, S_OK);
        assert_eq!(py.wait, Duration::ZERO);
        assert_eq!(py.deadline, t_yield);
        let k = state.kinds[ClockState::kind_index(FLIP)];
        assert_eq!(k.start, t_yield);
        assert_eq!(k.first, py.tick);
        assert_eq!(k.last, py.tick);
    }
}
