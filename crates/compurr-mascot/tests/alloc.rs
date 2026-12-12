//! `Anim::input` never allocates (CONTRACTS.md section 9), checked with a counting allocator over
//! every input kind, every motion level and long runs of time. The same allocator pins what the
//! halo adds to `draw`.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use compurr_mascot::{Anim, Badge, Channels, Input, Mood, Motion, Pill, Pose, Side, draw};

struct Counting;

thread_local! {
    static ALLOCATIONS: Cell<u64> = const { Cell::new(0) };
}

// SAFETY: every call is passed straight to the system allocator; the counter is a thread-local
// `Cell` with a const initialiser, so counting never allocates or recurses.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.with(|n| n.set(n.get() + 1));
        // SAFETY: same layout contract as the caller's.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` came from `System.alloc` with this layout.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOCATIONS.with(|n| n.set(n.get() + 1));
        // SAFETY: as for `alloc` and `dealloc`.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

fn allocations() -> u64 {
    ALLOCATIONS.with(Cell::get)
}

#[test]
fn input_never_allocates() {
    // The counter sees an allocation when there is one.
    let before = allocations();
    std::hint::black_box(vec![1u8; 10]);
    assert!(allocations() > before);

    let script = [
        Input::Tick,
        Input::PointerMove { x: 0.3, y: 0.5 },
        Input::PointerMove { x: 0.7, y: 0.5 },
        Input::PointerMove { x: 0.3, y: 0.5 },
        Input::PointerMove { x: 0.7, y: 0.5 },
        Input::PointerMove { x: 0.3, y: 0.5 },
        Input::PointerMove { x: 0.7, y: 0.5 },
        Input::PointerLeave,
        Input::Click,
        Input::Click,
        Input::Click,
        Input::Click,
        Input::Click,
        Input::Click,
        Input::Click,
        Input::DragStart,
        Input::DragEnd,
        Input::DropHover { accept: true, count: 5, unpack: false },
        Input::DropHover { accept: false, count: 0, unpack: true },
        Input::DropHover { accept: true, count: 2, unpack: true },
        Input::DropLeave,
        Input::DropHover { accept: true, count: 1, unpack: false },
        Input::Dropped,
        Input::JobProgress { fraction: None, verifying: false },
        Input::JobProgress { fraction: Some(0.5), verifying: false },
        Input::JobProgress { fraction: Some(0.8), verifying: true },
        Input::Queue(3),
        Input::JobPaused(true),
        Input::JobPaused(false),
        Input::JobDone { saved_percent: Some(42), warnings: true },
        Input::Acknowledge,
        Input::JobFailed,
        Input::JobDone { saved_percent: Some(0), warnings: false },
        Input::Edge(Some(Side::Left)),
        Input::Suspend(true),
        Input::Suspend(false),
        Input::Edge(None),
    ];
    for motion in [Motion::Full, Motion::Reduced, Motion::Minimal] {
        let mut anim = Anim::new(motion, 11);
        let mut now = 5_000u64;
        let mut calls = 0u32;
        let before = allocations();
        for round in 0..20u64 {
            for &input in &script {
                let s = anim.input(input, now);
                calls += 1;
                // Follow the timer for a while, as the app would.
                let mut next = s.next_tick_ms;
                for _ in 0..30 {
                    let Some(ms) = next else { break };
                    now += u64::from(ms);
                    next = anim.input(Input::Tick, now).next_tick_ms;
                    calls += 1;
                }
                now += 37 + round * 1_000;
                let _ = anim.pose(now);
                let _ = anim.tray();
            }
        }
        let made = allocations() - before;
        assert_eq!(made, 0, "{motion:?}: {made} allocations in {calls} calls");
        assert!(calls > 1_000);
    }
}

/// `draw` allocates inside tiny-skia (paths, strokes, the rasteriser) whatever this crate does.
/// What the crate adds for the halo is fixed: the silhouette's four buffers, however large the
/// canvas is and however many rows it has. Nothing is allocated per row or per pixel.
#[test]
fn the_halo_allocates_nothing_per_row() {
    let mut busy = Pose::rest(Mood::KneadA);
    busy.progress = Some(0.85);
    busy.verifying = true;
    busy.badge = Badge::Queue(3);
    let mut result = Pose::rest(Mood::Loaf);
    result.pill = Some(Pill::Saved(63));
    result.badge = Badge::Warn;
    let mut unpack = Pose::rest(Mood::Alert);
    unpack.pill = Some(Pill::Unpack);
    for pose in [Pose::rest(Mood::Sit), busy, result, unpack] {
        for size in [85u32, 171, 341, 683] {
            let mut px = vec![0u8; (size * size * 4) as usize];
            let mut count = |halo: bool| {
                let before = allocations();
                draw(&mut px, size, &pose, Channels::BgraPremul, halo);
                allocations() - before
            };
            let (plain, with_halo) = (count(false), count(true));
            assert_eq!(count(false), plain, "{pose:?} at {size}: the count is not steady");
            assert!(
                with_halo <= plain + 4,
                "{pose:?} at {size}: {plain} allocations without the halo, {with_halo} with it"
            );
        }
    }
}
