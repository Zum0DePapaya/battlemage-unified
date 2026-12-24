//! Per-2 MiB chunk monotonic write counters so [`super::Shadow::copy_stale`]
//! skips untouched 2 MiB chunks in O(1).
//!
//! Each journal shard keeps, per 2 MiB chunk ([`CHUNK_PAGES`] = 32 x 64 KiB
//! pages, aligned inside each 64 MiB stripe), a monotonic counter of write
//! notes. Each [`super::Shadow`] records per chunk the counter value seen
//! when a full walk of the copy's slice of that chunk left every page
//! [`fresh`]. While that chunk's mark has not advanced, no page in the chunk
//! can be stale and the entire chunk is skipped in O(1).
//!
//! Adapted from ref-vodka-latest `crates/larp-gpu/src/shadow/cold_skip.rs`
//! (GPL-3.0-or-later).

use std::collections::BTreeMap;
use std::ops::Range;

/// Pages per 2 MiB chunk (`32 * 64 KiB = 2 MiB`).
pub(crate) const CHUNK_PAGES: usize = 32;

/// Whether a page copied at asking `taken` (0: never) holds its last write,
/// found at asking `write` (0: none).
#[inline]
pub(crate) fn fresh(taken: u64, write: u64) -> bool {
    taken != 0 && write <= taken
}

/// A journal shard's written pages (`page -> asking`) paired with per-2 MiB
/// chunk monotonic write marks.
pub(crate) struct Written {
    pages: BTreeMap<usize, u64>,
    marks: BTreeMap<usize, u64>,
    notes: u64,
}

impl Written {
    /// Creates an empty journal shard.
    pub(crate) const fn new() -> Self {
        Written {
            pages: BTreeMap::new(),
            marks: BTreeMap::new(),
            notes: 0,
        }
    }

    /// Notes `page` found written at `asking`, advancing its 2 MiB chunk mark
    /// monotonically and returning any prior asking.
    pub(crate) fn insert(&mut self, page: usize, asking: u64) -> Option<u64> {
        self.note(page, asking, true)
    }

    /// Clears tracked pages and chunk marks overlapping `[first, last)` in tests.
    #[cfg(test)]
    pub(crate) fn clear_range(&mut self, first: usize, last: usize) {
        if first >= last {
            return;
        }
        let keys: Vec<usize> = self.pages.range(first..last).map(|(&p, _)| p).collect();
        for p in keys {
            self.pages.remove(&p);
        }
        let chunks = first / CHUNK_PAGES..last.div_ceil(CHUNK_PAGES);
        let mark_keys: Vec<usize> = self.marks.range(chunks).map(|(&c, _)| c).collect();
        for c in mark_keys {
            self.marks.remove(&c);
        }
    }

    fn note(&mut self, page: usize, asking: u64, mark: bool) -> Option<u64> {
        if mark {
            self.notes += 1;
            self.marks.insert(page / CHUNK_PAGES, self.notes);
        }
        self.pages.insert(page, asking)
    }

    /// Appends `[first, last)` written `(page, asking)` entries into `out` and,
    /// when `marks` is `Some`, appends the covering `(chunk, mark)` pairs.
    pub(crate) fn extend_noted(
        &self,
        first: usize,
        last: usize,
        marks: Option<&mut Vec<(usize, u64)>>,
        out: &mut Vec<(usize, u64)>,
    ) {
        if let Some(marks) = marks {
            let chunks = first / CHUNK_PAGES..last.div_ceil(CHUNK_PAGES);
            marks.extend(self.marks.range(chunks).map(|(&c, &m)| (c, m)));
        }
        out.extend(self.pages.range(first..last).map(|(&p, &w)| (p, w)));
    }
}

impl std::ops::Deref for Written {
    type Target = BTreeMap<usize, u64>;

    fn deref(&self) -> &Self::Target {
        &self.pages
    }
}

/// Inclusive page range `[first, last]` split at 2 MiB chunk boundaries.
pub(crate) fn spans(first: usize, last: usize) -> impl Iterator<Item = Range<usize>> {
    (first / CHUNK_PAGES..=last / CHUNK_PAGES).map(move |chunk| {
        (chunk * CHUNK_PAGES).max(first)..((chunk + 1) * CHUNK_PAGES).min(last + 1)
    })
}

/// Per-chunk verification cursor for a single `copy_stale` pass.
pub(crate) struct Chunks<'a> {
    pages: Range<usize>,
    verified: &'a mut Vec<u64>,
    marks: &'a [(usize, u64)],
}

impl<'a> Chunks<'a> {
    /// Initializes a chunk cursor over `pages` using `verified` and journal `marks`.
    pub(crate) fn new(
        verified: &'a mut Vec<u64>,
        pages: Range<usize>,
        marks: &'a [(usize, u64)],
    ) -> Self {
        let count = pages
            .end
            .div_ceil(CHUNK_PAGES)
            .saturating_sub(pages.start / CHUNK_PAGES);
        verified.resize(count, 0);
        Chunks {
            pages,
            verified,
            marks,
        }
    }

    fn of(&self, page: usize) -> (usize, u64) {
        let chunk = page / CHUNK_PAGES;
        let mark = self
            .marks
            .binary_search_by_key(&chunk, |m| m.0)
            .map_or(0, |i| self.marks[i].1);
        (chunk.saturating_sub(self.pages.start / CHUNK_PAGES), mark)
    }

    /// True if every page of `span` was verified fresh and its chunk mark has
    /// not advanced since.
    pub(crate) fn unchanged(&self, span: &Range<usize>) -> bool {
        let (at, mark) = self.of(span.start);
        self.verified.get(at).is_some_and(|&v| v != 0 && mark < v)
    }

    /// Records completion of `span`: stores `mark + 1` if all pages in the
    /// copy's slice of this chunk were walked and left fresh.
    pub(crate) fn walked(&mut self, span: &Range<usize>, all_fresh: bool) {
        let chunk = span.start / CHUNK_PAGES;
        let whole = span.start <= (chunk * CHUNK_PAGES).max(self.pages.start)
            && span.end >= ((chunk + 1) * CHUNK_PAGES).min(self.pages.end);
        if all_fresh && whole {
            let (at, mark) = self.of(span.start);
            if let Some(slot) = self.verified.get_mut(at) {
                *slot = mark + 1;
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::single_range_in_vec_init)]
mod tests {
    use super::*;

    struct Rig {
        pages: Range<usize>,
        copied: Vec<u64>,
        verified: Vec<u64>,
        written: Written,
        asked: u64,
    }

    type Walk = (Vec<Range<usize>>, usize);

    impl Rig {
        fn new(base: usize, pages: usize) -> Self {
            Rig {
                pages: base..base + pages,
                copied: vec![0; pages],
                verified: Vec::new(),
                written: Written::new(),
                asked: 0,
            }
        }

        fn ask(&mut self) -> u64 {
            self.asked += 1;
            self.asked
        }

        fn write(&mut self, page: usize) {
            let asking = self.ask();
            self.written.note(page, asking, true);
        }

        fn refresh(&mut self, first: usize, last: usize, skip: bool) -> Walk {
            let now = self.ask();
            self.refresh_at(now, first, last, skip, |_| true)
        }

        fn refresh_at(
            &mut self,
            now: u64,
            first: usize,
            last: usize,
            skip: bool,
            whole: impl Fn(usize) -> bool,
        ) -> Walk {
            let mut marks = Vec::new();
            let mut noted = Vec::new();
            self.written
                .extend_noted(first, last + 1, skip.then_some(&mut marks), &mut noted);
            let mut chunks =
                skip.then(|| Chunks::new(&mut self.verified, self.pages.clone(), &marks));
            let (mut runs, mut run, mut passed) = (Vec::new(), None, 0);
            let mut wi = 0usize;
            for span in spans(first, last) {
                if chunks.as_ref().is_some_and(|c| c.unchanged(&span)) {
                    runs.extend(run.take().map(|a| a..span.start));
                    passed += span.len();
                    continue;
                }
                if wi < noted.len() && noted[wi].0 < span.start {
                    wi += noted[wi..].partition_point(|&(p, _)| p < span.start);
                }
                let mut all_fresh = true;
                for page in span.clone() {
                    let write = if wi < noted.len() && noted[wi].0 == page {
                        let w = noted[wi].1;
                        wi += 1;
                        w
                    } else {
                        0
                    };
                    let at = &mut self.copied[page - self.pages.start];
                    if !fresh(*at, write) {
                        if whole(page) {
                            *at = now;
                        }
                        all_fresh &= fresh(*at, write);
                        run.get_or_insert(page);
                    } else {
                        runs.extend(run.take().map(|a| a..page));
                    }
                }
                if let Some(chunks) = chunks.as_mut() {
                    chunks.walked(&span, all_fresh);
                }
            }
            runs.extend(run.map(|a| a..last + 1));
            (runs, passed)
        }
    }

    #[test]
    fn spans_are_cut_where_chunks_begin() {
        assert_eq!(spans(5, 5).collect::<Vec<_>>(), [5..6]);
        assert_eq!(
            spans(31, 64).collect::<Vec<_>>(),
            [31..32, 32..64, 64..65]
        );
    }

    #[test]
    fn the_first_walk_takes_all_and_the_next_passes_over_all() {
        let mut r = Rig::new(40, 100);
        assert_eq!(r.refresh(40, 139, true), (vec![40..140], 0));
        assert_eq!(r.refresh(40, 139, true), (vec![], 100));
    }

    #[test]
    fn a_write_has_its_chunk_walked_and_no_other() {
        let mut r = Rig::new(0, 128);
        r.refresh(0, 127, true);
        r.write(70);
        assert_eq!(r.refresh(0, 127, true), (vec![70..71], 96));
        assert_eq!(r.refresh(0, 127, true), (vec![], 128));
    }

    #[test]
    fn a_chunk_walked_in_part_is_not_remembered() {
        let mut r = Rig::new(0, 64);
        r.refresh(0, 39, true);
        assert_eq!(r.refresh(0, 63, true), (vec![40..64], 32));
    }

    #[test]
    fn a_page_taken_in_part_keeps_its_chunk_walked() {
        let mut r = Rig::new(0, 32);
        let now = r.ask();
        r.refresh_at(now, 0, 31, true, |p| p != 5);
        assert_eq!(r.refresh(0, 31, true), (vec![5..6], 0));
    }

    #[test]
    fn a_write_numbered_after_the_standing_asking_keeps_its_chunk_walked() {
        let mut r = Rig::new(0, 32);
        r.refresh(0, 31, true);
        let standing = r.ask();
        r.write(3);
        for _ in 0..2 {
            assert_eq!(
                r.refresh_at(standing, 0, 31, true, |_| true),
                (vec![3..4], 0)
            );
        }
        assert_eq!(r.refresh(0, 31, true), (vec![3..4], 0));
        assert_eq!(r.refresh(0, 31, true), (vec![], 32));
    }

    #[test]
    fn a_passed_over_chunk_ends_a_run_where_it_starts() {
        let mut r = Rig::new(0, 96);
        r.refresh(32, 63, true);
        assert_eq!(r.refresh(0, 95, true), (vec![0..32, 64..96], 32));
    }

    #[test]
    fn skipped_chunk_with_historical_writes_does_not_misalign_cursor() {
        // Chunk 0 has a historical write (already copied), Chunk 1 has a fresh write.
        // Skipping Chunk 0 must advance the `noted` cursor past Chunk 0's entry.
        let mut r = Rig::new(0, 64);
        r.write(5);
        r.refresh(0, 63, true);
        assert_eq!(r.refresh(0, 63, true), (vec![], 64));
        r.write(40);
        assert_eq!(r.refresh(0, 63, true), (vec![40..41], 32));
        assert_eq!(r.refresh(0, 63, true), (vec![], 64));
    }

    #[test]
    fn the_same_runs_with_and_without_the_skip() {
        let (mut on, mut off) = (Rig::new(17, 300), Rig::new(17, 300));
        let mut x: u64 = 0x2545_f491_4f6c_dd1d;
        let mut next = move |n: usize| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x % n as u64) as usize
        };
        let (mut standing, mut passed) = (None, 0);
        for _ in 0..20_000 {
            match next(8) {
                0 | 1 => {
                    let p = 17 + next(300);
                    on.write(p);
                    off.write(p);
                }
                2 => {
                    let asking = on.ask();
                    assert_eq!(asking, off.ask());
                    standing = Some(asking);
                }
                3 => standing = None,
                _ => {
                    let a = 17 + next(300);
                    let b = (a + next(200)).min(316);
                    let new = on.ask();
                    assert_eq!(new, off.ask());
                    let now = standing.unwrap_or(new);
                    let (head, tail) = (next(2) == 0, next(2) == 0);
                    let whole = move |p| !(p == a && head || p == b && tail);
                    let (runs_on, skipped) = on.refresh_at(now, a, b, true, whole);
                    let (runs_off, none) = off.refresh_at(now, a, b, false, whole);
                    assert_eq!(runs_on, runs_off);
                    assert_eq!(on.copied, off.copied);
                    assert_eq!(none, 0);
                    passed += skipped;
                }
            }
        }
        assert!(passed > 0);
    }

    #[test]
    fn every_note_moves_its_chunks_mark_and_none_while_off() {
        let mut w = Written::new();
        w.note(3, 9, false);
        let mut marks = Vec::new();
        let mut noted = Vec::new();
        w.extend_noted(0, 64, Some(&mut marks), &mut noted);
        assert_eq!(noted, [(3, 9)]);
        assert!(marks.is_empty());
        w.note(3, 9, true);
        w.note(33, 9, true);
        noted.clear();
        w.extend_noted(0, 64, Some(&mut marks), &mut noted);
        assert_eq!(marks, [(0, 1), (1, 2)]);
        w.note(3, 9, true);
        marks.clear();
        noted.clear();
        w.extend_noted(0, 32, Some(&mut marks), &mut noted);
        assert_eq!(marks, [(0, 3)]);
        assert_eq!(w.get(&33), Some(&9), "read as the map it holds");
    }
}
