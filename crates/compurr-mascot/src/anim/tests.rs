//! The timer contract and the interactions of CONTRACTS.md section 9, for all three motion levels.
//!
//! `App` stands in for the app: it feeds inputs, keeps the one timer, fires it exactly when due and
//! checks the pinned rules on every single result, so every test below also checks them.

use super::*;

const MOTIONS: [Motion; 3] = [Motion::Full, Motion::Reduced, Motion::Minimal];
const QUIET: Schedule = Schedule { redraw: false, next_tick_ms: None, tolerance_ms: 0 };

fn is_burst(s: Schedule) -> bool {
    s.next_tick_ms == Some(BURST_TICK) && s.tolerance_ms == BURST_TOLERANCE
}

/// The inputs the user causes; only these may start a reaction burst.
fn from_user(input: Input) -> bool {
    matches!(
        input,
        Input::Click
            | Input::PointerMove { .. }
            | Input::Dropped
            | Input::DropHover { .. }
            | Input::DragStart
            | Input::DragEnd
    )
}

fn progress(f: f32) -> Input {
    Input::JobProgress { fraction: Some(f), verifying: false }
}

fn hover(accept: bool) -> Input {
    Input::DropHover { accept, count: 3, unpack: false }
}

fn done(saved: Option<u8>, warnings: bool) -> Input {
    Input::JobDone { saved_percent: saved, warnings }
}

struct App {
    anim: Anim,
    now: u64,
    deadline: Option<u64>,
    /// Timer wakes outside a job that are not part of a burst or a blink.
    ambient: Vec<u64>,
    /// Time of the last `Sleep` wake.
    slept_at: Option<u64>,
    last: Schedule,
    /// When set, every timer fires late by a random part of its tolerance (timer coalescing).
    jitter: Option<u32>,
    /// Every timer fires this many ms late, on top of any jitter (a busy machine).
    late: u64,
    /// Time of every redraw.
    redraws: Vec<u64>,
}

impl App {
    fn new(motion: Motion) -> App {
        App::seeded(motion, 7)
    }

    fn seeded(motion: Motion, seed: u32) -> App {
        let mut app = App {
            anim: Anim::new(motion, seed),
            now: 10_000,
            deadline: None,
            ambient: Vec::new(),
            slept_at: None,
            last: QUIET,
            jitter: None,
            late: 0,
            redraws: Vec::new(),
        };
        app.send(Input::Tick);
        app
    }

    fn pose(&self) -> Pose {
        self.anim.pose(self.now)
    }

    fn mood(&self) -> Mood {
        self.pose().mood
    }

    /// Time left on the timer.
    fn left(&self) -> Option<u64> {
        self.deadline.map(|d| d - self.now)
    }

    /// Feeds one input now and checks the pinned rules on the result.
    fn send(&mut self, input: Input) -> Schedule {
        let drawn = self.redraws.last().copied().unwrap_or(0);
        let before = (self.anim.burst, self.anim.job, self.anim.shown, drawn);
        let s = self.anim.input(input, self.now);
        self.check(input, s, before);
        if s.redraw {
            self.redraws.push(self.now);
        }
        self.deadline = s.next_tick_ms.map(|ms| self.now + u64::from(ms));
        self.last = s;
        s
    }

    /// Lets `ms` pass, firing the timer whenever it is due.
    fn wait(&mut self, ms: u64) {
        let end = self.now + ms;
        while let Some(d) = self.deadline {
            let late = self.late
                + match &mut self.jitter {
                    Some(r) => {
                        *r ^= *r << 13;
                        *r ^= *r >> 17;
                        *r ^= *r << 5;
                        u64::from(*r % (self.last.tolerance_ms + 1))
                    }
                    None => 0,
                };
            if d + late > end {
                break;
            }
            self.now = d + late;
            self.fire();
        }
        self.now = end;
    }

    /// The timer fires. Rule 2: ambient wakes outside a job are at least 4,000 ms apart.
    fn fire(&mut self) {
        let a = &self.anim;
        let ambient = a.burst.is_none() && a.blink_close.is_none() && !a.job;
        let awake = a.base != Base::Sleep;
        let knead = matches!(a.pending(), Some((Wake::Knead, at)) if at == self.now);
        let s = self.send(Input::Tick);
        if knead {
            let step = self.anim.knead_period();
            assert_eq!(s.next_tick_ms.map(u64::from), Some(step), "knead step");
        }
        if ambient {
            if let Some(&last) = self.ambient.last() {
                assert!(
                    self.now >= last + AMBIENT_GAP,
                    "{:?}: ambient wakes at {last} and {}",
                    self.anim.motion,
                    self.now
                );
            }
            self.ambient.push(self.now);
            if awake && self.anim.base == Base::Sleep {
                self.slept_at = Some(self.now);
            }
        }
    }

    /// Lets a running burst finish.
    fn finish_burst(&mut self) {
        self.wait(300);
    }

    fn check(
        &mut self,
        input: Input,
        s: Schedule,
        (burst_before, job_before, shown_before, drawn_before): (
            Option<(Burst, u64)>,
            bool,
            Pose,
            u64,
        ),
    ) {
        let now = self.now;
        let a = &self.anim;
        let motion = a.motion;
        if a.suspended {
            assert_eq!(s, QUIET, "{input:?} while suspended");
            return;
        }

        // Rule 4: a burst starts only from the user's own input, and never with Minimal.
        if let Some((_, start)) = a.burst
            && a.burst != burst_before
        {
            assert!(start == now && from_user(input), "{motion:?}: {input:?} started a burst");
            assert_ne!(motion, Motion::Minimal, "{input:?} started a burst");
        }
        // A burst is a run of 16 ms ticks that ends within 300 ms of its input.
        if is_burst(s) {
            let (_, start) = a.burst.expect("a 16 ms tick without a burst");
            assert!(now + u64::from(BURST_TICK) <= start + 300, "burst past 300 ms");
        } else {
            assert!(a.burst.is_none(), "{input:?}: a burst without its 16 ms tick");
        }

        // Rule 3: below 1,000 ms only in bursts, the blink and the Full knead step; with Reduced
        // only in bursts, plus the time left to a knead step announced a whole second ahead.
        if let Some(ms) = s.next_tick_ms
            && ms < 1_000
            && !is_burst(s)
        {
            let ok = match motion {
                Motion::Full => {
                    (a.blink_close.is_some() && s.tolerance_ms == 16 && ms <= 80)
                        || (a.job && s.tolerance_ms == 50 && ms <= 250)
                }
                Motion::Reduced => {
                    let d = a.knead_due;
                    (input != Input::Tick || burst_before.is_some())
                        && a.job
                        && s.tolerance_ms == 250
                        && (now + u64::from(ms) == d || (ms == 1 && now >= d && now <= d + 250))
                }
                Motion::Minimal => false,
            };
            assert!(ok, "{motion:?}: {input:?} at {now} gave {s:?}");
        }

        // Rule 1: during a job the ring is drawn at most once per 250 ms. Progress redraws when
        // the verifying flag changed; otherwise only when the ring moved by 1/64 of a turn since
        // the last frame and that frame is at least 250 ms old with Reduced and Minimal, or at
        // least 500 ms old with Full, where the knead step draws the ring (PLAN 21.9 D3). (When a
        // late timer lets progress arrive after a burst's end but before its last tick, that
        // progress draws the burst's last frame.)
        let ring_gap = if motion == Motion::Full { 500 } else { 250 };
        let burst_ended = burst_before.is_some() && a.burst.is_none();
        if let Input::JobProgress { fraction, verifying } = input
            && job_before
            && !burst_ended
        {
            let fraction = fraction.map(|f| if f.is_finite() { f.clamp(0.0, 1.0) } else { 0.0 });
            let moved = match (shown_before.progress, fraction) {
                (Some(a), Some(b)) => (a - b).abs() >= RING_STEP,
                (None, None) => false,
                _ => true,
            };
            let ring_frame = moved && now >= drawn_before + ring_gap;
            assert_eq!(
                s.redraw,
                ring_frame || verifying != shown_before.verifying,
                "{motion:?}: {input:?} at {now}, last frame at {drawn_before}: shown \
                 {shown_before:?}, now {:?}",
                a.pose(now)
            );
        }
        // Nothing else draws a frame that only moves the ring, except the one after `Suspend`.
        if s.redraw && job_before && a.job && input != Input::Suspend(false) {
            let pose = a.pose(now);
            let unmoved = Pose { progress: shown_before.progress, ..pose };
            if pose.progress != shown_before.progress && unmoved == shown_before {
                assert!(
                    matches!(input, Input::JobProgress { .. }) && now >= drawn_before + ring_gap,
                    "{motion:?}: {input:?} at {now} redrew only the ring, last frame at \
                     {drawn_before}"
                );
            }
        }

        // The timer table: these states have no timer once their burst has ended.
        let pose = a.pose(now);
        let still = matches!(
            pose.mood,
            Mood::Sleep | Mood::Alert | Mood::Refuse | Mood::Paused | Mood::Sad | Mood::Carried
        ) || (matches!(pose.mood, Mood::Loaf | Mood::Sit) && pose.badge == Badge::Warn);
        if still && a.burst.is_none() {
            assert_eq!(s.next_tick_ms, None, "{motion:?}: {:?} after {input:?}", pose.mood);
        }
        assert!(pose.scale.0.is_finite() && pose.scale.1.is_finite());
        assert!((0.5..=1.5).contains(&pose.scale.0) && (0.5..=1.5).contains(&pose.scale.1));
        if let Some(p) = pose.progress {
            assert!((0.0..=1.0).contains(&p));
        }
    }

    /// Strokes across the body: `reversals` changes of direction, `gap` ms apart.
    fn pet(&mut self, reversals: usize, gap: u64) {
        if self.anim.pointer_x.is_none() {
            self.send(Input::PointerMove { x: 0.38, y: 0.5 });
            self.wait(gap);
            self.send(Input::PointerMove { x: 0.62, y: 0.5 });
        }
        for _ in 0..reversals {
            let x = 1.0 - self.anim.pointer_x.unwrap();
            self.wait(gap);
            self.send(Input::PointerMove { x, y: 0.5 });
        }
    }

    fn start_job(&mut self) {
        self.send(hover(true));
        self.send(Input::Dropped);
        self.send(Input::JobProgress { fraction: None, verifying: false });
        self.finish_burst();
        self.send(progress(0.1));
    }

    fn fall_asleep(&mut self) {
        self.wait(SLEEP_AFTER + 1_000);
        assert_eq!(self.mood(), Mood::Sleep);
        assert_eq!(self.deadline, None);
    }
}

#[test]
fn sit_has_one_one_shot_and_sleeps_after_60_s() {
    for motion in MOTIONS {
        let mut app = App::new(motion);
        let start = app.now;
        assert_eq!(app.mood(), Mood::Sit);
        let s = app.last;
        let ms = u64::from(s.next_tick_ms.unwrap());
        assert_eq!(s.tolerance_ms, 2_000);
        match motion {
            Motion::Full => assert!((BLINK_MIN..=BLINK_MAX).contains(&ms), "{ms}"),
            _ => assert_eq!(ms, SLEEP_AFTER),
        }
        app.wait(SLEEP_AFTER + 5_000);
        assert_eq!(app.mood(), Mood::Sleep, "{motion:?}");
        assert_eq!(app.deadline, None);
        let slept = app.slept_at.unwrap();
        assert!(
            slept + EARLY >= start + SLEEP_AFTER && slept <= start + SLEEP_AFTER,
            "{motion:?} slept at {}",
            slept - start
        );
        // Nothing after that.
        let wakes = app.ambient.len();
        app.wait(3_600_000);
        assert_eq!(app.ambient.len(), wakes);
        if motion != Motion::Full {
            assert_eq!(wakes, 1, "{motion:?}: only the sleep timeout");
        }
    }
}

#[test]
fn blink_only_with_full_and_from_the_seed() {
    let blinks = |motion: Motion, seed: u32| {
        let mut app = App::seeded(motion, seed);
        let mut times = Vec::new();
        for _ in 0..70_000 / 16 {
            app.wait(16);
            if app.mood() == Mood::Blink {
                if times.last().is_none_or(|&t| app.now > t + 100) {
                    times.push(app.now);
                }
                // A blink lasts 80 ms.
                assert!(app.left().unwrap() <= BLINK);
            }
        }
        times
    };
    let a = blinks(Motion::Full, 1);
    assert!(a.len() >= 4, "{a:?}");
    assert_eq!(a, blinks(Motion::Full, 1), "same seed, same blinks");
    assert_ne!(a, blinks(Motion::Full, 2), "another seed, other blinks");
    for w in a.windows(2) {
        assert!(w[1] - w[0] >= BLINK_MIN, "{a:?}");
    }
    assert!(blinks(Motion::Reduced, 1).is_empty());
    assert!(blinks(Motion::Minimal, 1).is_empty());
}

#[test]
fn knead_steps_per_motion() {
    for motion in MOTIONS {
        let mut app = App::new(motion);
        app.start_job();
        let s = app.send(progress(0.2));
        let mut moods = vec![app.mood()];
        for _ in 0..16 {
            app.wait(250);
            moods.push(app.mood());
        }
        match motion {
            Motion::Full => {
                assert_eq!(s.tolerance_ms, 50);
                for w in moods.windows(2) {
                    assert_ne!(w[0], w[1], "Full: a step every 250 ms");
                }
            }
            Motion::Reduced => {
                assert_eq!(s.tolerance_ms, 250);
                let changes = moods.windows(2).filter(|w| w[0] != w[1]).count();
                assert_eq!(changes, 4, "Reduced: one step a second: {moods:?}");
            }
            Motion::Minimal => {
                assert_eq!(s.next_tick_ms, None);
                assert!(moods.iter().all(|&m| m == Mood::KneadA), "{moods:?}");
            }
        }
        assert!(moods.iter().all(|m| matches!(m, Mood::KneadA | Mood::KneadB)));
        assert_eq!(app.anim.tray(), (TrayState::Working, Some(0.2)));
    }
}

/// Slow progress, a thousandth of a turn every 100 ms. With Minimal every 1/64 of a turn is a frame
/// of its own. With Full and Reduced the knead steps draw the ring (with Reduced once a second, less
/// than 1/64 of a turn at this speed), so progress itself redraws only for the switch to checking,
/// and with Reduced once more to show the ring when it first appears, a second before the knead
/// step would.
#[test]
fn progress_redraws_once_per_64th_of_a_turn() {
    for motion in MOTIONS {
        let mut app = App::new(motion);
        app.start_job();
        let mut redraws = 0;
        for i in 100..=1000 {
            let f = i as f32 / 1000.0;
            let verifying = f >= 0.7;
            app.wait(100);
            let shown = app.anim.shown;
            let s = app.send(Input::JobProgress { fraction: Some(f), verifying });
            if s.redraw {
                redraws += 1;
                let step = shown.progress.is_none_or(|last| (f - last).abs() >= RING_STEP);
                assert!(step || verifying != shown.verifying, "{motion:?}: {f} after {shown:?}");
            }
        }
        match motion {
            // 0.9 of a turn is 57.6 steps of 1/64; steps of 0.001 land a little past each one.
            Motion::Minimal => assert!((52..=58).contains(&redraws), "{motion:?}: {redraws}"),
            Motion::Reduced => assert_eq!(redraws, 2, "{motion:?}"),
            Motion::Full => assert_eq!(redraws, 1, "{motion:?}"),
        }
        assert_eq!(app.pose().progress, Some(1.0));
        assert!(app.pose().verifying);
    }
}

/// PLAN 8 "Loaf redraws while working" and rule 1: during a job the ring is drawn at most once per
/// 250 ms. Jobs of 2 s, 20 s and 120 s are fed the way the app feeds them: the drop, then progress
/// every 100 ms (scanning first, then a fraction rising linearly to 1, checking from 0.7 on, like
/// the app's ring), and a tick whenever the schedule asks for one. Counted from the end of the gulp
/// (with Minimal, which has none, from the first progress) to the `JobDone`: at most 4 frames in
/// any second with Full, 5 with Reduced and 4 with Minimal, besides the one frame the switch to
/// checking draws; and at most 6 a second on average, that frame included.
#[test]
fn working_redraws_stay_under_the_cap() {
    let mut report = Vec::new();
    let mut failures = Vec::new();
    for motion in MOTIONS {
        let cap = if motion == Motion::Reduced { 5 } else { 4 };
        for secs in [2u64, 20, 120] {
            let what = format!("{motion:?}, {secs} s job");
            let len = secs * 1_000;
            let mut app = App::new(motion);
            app.wait(2_000);
            app.send(Input::Dropped);
            let dropped = app.now;
            let mut first = None;
            let mut checking = false;
            // Index in `redraws` of the frame the switch to checking drew.
            let mut flip = None;
            for k in 1..=len / 100 {
                app.wait(100);
                let fraction = (k > 1).then(|| (k * 100) as f32 / len as f32);
                let verifying = fraction.is_some_and(|f| f >= 0.7);
                let s = app.send(Input::JobProgress { fraction, verifying });
                first.get_or_insert(app.now);
                if verifying && !checking {
                    checking = true;
                    if s.redraw {
                        flip = Some(app.redraws.len() - 1);
                    } else {
                        failures.push(format!("{what}: the switch to checking did not redraw"));
                    }
                }
            }
            // The gulp's last frame: progress re-arms the 16 ms timer, so it may come a few ms
            // after the gulp's length.
            let start = match motion {
                Motion::Minimal => first.unwrap(),
                _ => app
                    .redraws
                    .iter()
                    .copied()
                    .find(|&t| t >= dropped + Burst::Gulp.length())
                    .unwrap(),
            };
            let span = app.now - start;
            let counted: Vec<usize> =
                (0..app.redraws.len()).filter(|&i| app.redraws[i] > start).collect();
            let others: Vec<u64> =
                counted.iter().filter(|&&i| Some(i) != flip).map(|&i| app.redraws[i]).collect();
            let peak = others
                .iter()
                .map(|&t| others.iter().filter(|&&u| (t..t + 1_000).contains(&u)).count())
                .max()
                .unwrap_or(0);
            let rate = counted.len() as f64 * 1_000.0 / span as f64;
            report.push(format!(
                "{what}: {} redraws in {span} ms = {rate:.2} a second; at most {peak} in any \
                 second besides the checking frame",
                counted.len()
            ));
            if peak > cap {
                failures.push(format!("{what}: {peak} frames in one second, cap {cap}"));
            }
            if rate > 6.0 {
                failures.push(format!("{what}: {rate:.2} a second on average, gate 6"));
            }
            // At the `JobDone` the ring is at the final fraction; the result replaces it at once.
            let pose = app.pose();
            if (pose.progress, pose.verifying) != (Some(1.0), true) {
                failures.push(format!(
                    "{what}: the ring at the JobDone is {:?}, checking {}",
                    pose.progress, pose.verifying
                ));
            }
            assert_eq!(app.anim.tray(), (TrayState::Working, Some(1.0)), "{what}");
            assert!(app.send(done(Some(40), false)).redraw, "{what}");
            assert_eq!(app.pose().progress, None, "{what}");
        }
    }
    println!("{}", report.join("\n"));
    assert!(failures.is_empty(), "{failures:#?}");
}

/// The end of a job redraws at once, also with files over Loaf, where it changes nothing but the
/// ring.
#[test]
fn the_end_of_a_job_redraws_at_once() {
    for motion in MOTIONS {
        for end in [done(Some(40), false), done(None, false), Input::JobFailed] {
            let mut app = App::new(motion);
            app.start_job();
            app.wait(600);
            app.send(progress(0.6));
            app.send(hover(true));
            app.finish_burst();
            assert!(app.send(end).redraw, "{motion:?}: {end:?}");
            assert_eq!(app.anim.shown.progress, None, "{motion:?}: {end:?}");
        }
    }
}

/// A paused job draws nothing: progress that keeps coming with the same fraction asks for no frame
/// and no timer, in every motion level, until the job goes on.
#[test]
fn a_paused_job_does_not_redraw() {
    for motion in MOTIONS {
        let mut app = App::new(motion);
        app.start_job();
        for k in 3..=10 {
            app.wait(100);
            app.send(progress(k as f32 / 20.0));
        }
        assert!(app.send(Input::JobPaused(true)).redraw, "{motion:?}");
        let frames = app.redraws.len();
        for _ in 0..100 {
            app.wait(100);
            let s = app.send(progress(0.5));
            assert_eq!(s.next_tick_ms, None, "{motion:?}");
        }
        assert_eq!(app.redraws.len(), frames, "{motion:?}: redrawn while paused");
        assert_eq!(app.deadline, None);
        assert!(app.send(Input::JobPaused(false)).redraw, "{motion:?}");
        assert_eq!(app.pose().progress, Some(0.5), "{motion:?}");
    }
}

/// PLAN 21.9 D3: with Full, a progress report draws the ring by itself when no frame at all has been
/// drawn for 500 ms. Starts a Full job, applies `setup`, then feeds progress every 100 ms for 20 s,
/// the ring moving a 250th of a turn each time (1/64 in 400 ms). Counted from 300 ms in, when a
/// burst `setup` began is over: the longest gap between frames, from the last frame before that to
/// the last progress, is at most 600 ms (500 ms plus one progress interval), and no second holds
/// more than 5 frames.
fn ring_keeps_moving(what: &str, setup: impl FnOnce(&mut App)) {
    let mut app = App::new(Motion::Full);
    app.start_job();
    setup(&mut app);
    let start = app.now;
    let from = app.anim.progress.unwrap();
    for k in 1..=200 {
        app.wait(100);
        app.send(progress(from + k as f32 * 0.004));
    }
    let settled = start + 300;
    let frames: Vec<u64> = app.redraws.iter().copied().filter(|&t| t > settled).collect();
    let last_before = app.redraws.iter().copied().rfind(|&t| t <= settled);
    let edges: Vec<u64> =
        last_before.into_iter().chain(frames.iter().copied()).chain([app.now]).collect();
    let gap = edges.windows(2).map(|w| w[1] - w[0]).max().unwrap();
    let peak = frames
        .iter()
        .map(|&t| frames.iter().filter(|&&u| (t..t + 1_000).contains(&u)).count())
        .max()
        .unwrap_or(0);
    println!(
        "Full, {what}: {} frames in 20 s, longest gap {gap} ms, at most {peak} in any second",
        frames.len()
    );
    assert!(
        gap <= 600 && peak <= 5,
        "Full, {what}: longest gap {gap} ms (at most 600), {peak} frames in one second (at most 5)"
    );
    assert!(app.anim.job, "Full, {what}: still working");
}

#[test]
fn full_ring_moves_while_carried() {
    ring_keeps_moving("carried", |app| {
        app.send(Input::DragStart);
    });
}

#[test]
fn full_ring_moves_while_files_hover() {
    ring_keeps_moving("files over Loaf", |app| {
        app.send(hover(true));
    });
}

#[test]
fn full_ring_moves_with_timers_60_ms_late() {
    ring_keeps_moving("timers 60 ms late", |app| app.late = 60);
}

#[test]
fn full_ring_moves_with_timers_160_ms_late() {
    ring_keeps_moving("timers 160 ms late", |app| app.late = 160);
}

/// D3 draws only a ring that moved: with Full, 20 s of progress that moves the ring less than 1/64
/// of a turn while Loaf is carried or files hover, or none at all while the job is paused, draws
/// nothing.
#[test]
fn full_still_ring_draws_nothing() {
    for (what, input, step) in [
        ("carried", Input::DragStart, 0.00005),
        ("files over Loaf", hover(true), 0.00005),
        ("paused", Input::JobPaused(true), 0.0),
    ] {
        let mut app = App::new(Motion::Full);
        app.start_job();
        app.send(input);
        app.finish_burst();
        assert_eq!(app.anim.shown.progress, Some(0.1), "Full, {what}");
        let frames = app.redraws.len();
        for k in 1..=200 {
            app.wait(100);
            app.send(progress(0.1 + k as f32 * step));
        }
        assert_eq!(app.redraws.len(), frames, "Full, {what}: redrawn");
        assert_eq!(app.deadline, None, "Full, {what}");
    }
}

/// D3 with knead timers on time: a frame is never 500 ms old, so the fallback never fires. Full jobs
/// of 2 s, 20 s and 120 s, fed like `working_redraws_stay_under_the_cap`, draw from the drop to the
/// `JobDone` exactly the frames they drew before D3, progress draws only the job's first frame and
/// the switch to checking, and the working part averages at most 6 frames a second.
#[test]
fn full_on_time_jobs_draw_what_they_drew_before() {
    let mut drawn = Vec::new();
    for secs in [2u64, 20, 120] {
        let len = secs * 1_000;
        let mut app = App::new(Motion::Full);
        app.wait(2_000);
        let from = app.redraws.len();
        app.send(Input::Dropped);
        let dropped = app.now;
        let mut by_progress = 0;
        for k in 1..=len / 100 {
            app.wait(100);
            let fraction = (k > 1).then(|| (k * 100) as f32 / len as f32);
            let s = app.send(Input::JobProgress {
                fraction,
                verifying: fraction.is_some_and(|f| f >= 0.7),
            });
            by_progress += usize::from(s.redraw);
        }
        let frames = app.redraws.len() - from;
        let start =
            app.redraws.iter().copied().find(|&t| t >= dropped + Burst::Gulp.length()).unwrap();
        let working = app.redraws.iter().filter(|&&t| t > start).count();
        let rate = working as f64 * 1_000.0 / (app.now - start) as f64;
        println!(
            "Full, {secs} s job on time: {frames} frames from the drop, {by_progress} drawn by \
             progress, {rate:.2} a second over the working part"
        );
        assert_eq!(by_progress, 2, "Full, {secs} s job: progress frames");
        assert!(rate <= 6.0, "Full, {secs} s job: {rate:.2} a second");
        drawn.push(frames);
    }
    // Measured on the code before D3.
    assert_eq!(drawn, [20, 92, 492]);
}

#[test]
fn result_holds_10_min_then_sleeps() {
    for motion in MOTIONS {
        let mut app = App::new(motion);
        app.start_job();
        app.wait(1_000);
        let s = app.send(done(Some(42), false));
        assert_eq!(app.mood(), Mood::Loaf);
        assert_eq!(app.pose().pill, Some(Pill::Saved(42)));
        assert_eq!(app.anim.tray(), (TrayState::Done, None));
        assert_eq!((s.next_tick_ms, s.tolerance_ms), (Some(600_000), 60_000));
        app.wait(599_000);
        assert_eq!(app.mood(), Mood::Loaf);
        app.wait(1_000);
        assert_eq!(app.mood(), Mood::Sleep, "{motion:?}");
        assert_eq!(app.pose().pill, None);
        assert_eq!(app.deadline, None);
    }
}

#[test]
fn result_with_warnings_waits_for_the_user() {
    for motion in MOTIONS {
        let mut app = App::new(motion);
        app.start_job();
        let s = app.send(done(Some(30), true));
        assert_eq!(app.mood(), Mood::Loaf);
        assert_eq!(app.pose().badge, Badge::Warn);
        assert_eq!(app.anim.tray().0, TrayState::Warn);
        assert_eq!(s.next_tick_ms, None);
        app.wait(3_600_000);
        assert_eq!(app.mood(), Mood::Loaf);
        app.send(Input::Acknowledge);
        assert_eq!(app.mood(), Mood::Sit);
        assert_eq!(app.pose().badge, Badge::None);
        app.fall_asleep();
    }
}

/// The count to sleep runs from the last input the user made. The end of the glow that a pet or a
/// boop leaves behind is a timer, not an input, and does not restart it.
#[test]
fn sleep_comes_60_s_after_the_last_user_input() {
    type Act = fn(&mut App);
    let pet: Act = |app| app.pet(5, 150);
    let boop: Act = |app| {
        app.send(Input::Click);
    };
    let carry: Act = |app| {
        app.send(Input::DragStart);
        app.wait(900);
        app.send(Input::DragEnd);
    };
    let acts: [(&str, Act); 3] = [("pet", pet), ("boop", boop), ("carry", carry)];
    for motion in MOTIONS {
        for (name, act) in acts {
            let mut app = App::new(motion);
            app.wait(2_000);
            act(&mut app);
            let last_input = app.now;
            app.wait(SLEEP_AFTER - 1_001);
            assert_ne!(app.mood(), Mood::Sleep, "{motion:?} {name}: asleep too early");
            app.wait(1_001);
            assert_eq!(app.mood(), Mood::Sleep, "{motion:?} {name}: awake after 60 s");
            assert_eq!(
                app.slept_at.map(|t| t - last_input),
                Some(SLEEP_AFTER),
                "{motion:?} {name}"
            );
            assert_eq!(app.deadline, None);
        }
    }
}

/// An input the user did not cause may bring sleep forward by up to a second, never push it back.
#[test]
fn sleep_may_come_a_second_early_but_never_late() {
    for motion in MOTIONS {
        let mut app = App::new(motion);
        app.send(Input::Click);
        let last_input = app.now;
        app.wait(SLEEP_AFTER - 1_500);
        app.send(Input::Queue(0));
        assert_ne!(app.mood(), Mood::Sleep, "{motion:?}: 1.5 s early");
        app.wait(700);
        let s = app.send(Input::Edge(None));
        assert_eq!(app.mood(), Mood::Sleep, "{motion:?}: within the last second");
        assert_eq!(app.now - last_input, SLEEP_AFTER - 800);
        assert!(s.redraw && s.next_tick_ms.is_none());
    }
}

/// The first input of any kind starts the timers, whenever it comes.
#[test]
fn the_first_input_starts_the_timers() {
    for motion in MOTIONS {
        let mut anim = Anim::new(motion, 5);
        assert_eq!(anim.pose(0), Pose::rest(Mood::Sit));
        let start = 7_654_321;
        let s = anim.input(Input::Edge(None), start);
        let ms = u64::from(s.next_tick_ms.expect("a timer from the first input"));
        match motion {
            Motion::Full => assert!((BLINK_MIN..=BLINK_MAX).contains(&ms), "{ms}"),
            _ => assert_eq!(ms, SLEEP_AFTER, "{motion:?}"),
        }
        assert_eq!(anim.pose(start).mood, Mood::Sit);
    }
}

/// `Edge` adds no wake: its reply restates the schedule that was already pending.
#[test]
fn edge_restates_the_schedule() {
    for motion in MOTIONS {
        let mut app = App::new(motion);
        app.wait(1_234);
        let before = app.deadline;
        for edge in [Some(Side::Left), None, Some(Side::Top)] {
            let s = app.send(Input::Edge(edge));
            assert!(!s.redraw, "{motion:?}: awake, an edge changes nothing");
            assert_eq!(app.deadline, before, "{motion:?}");
            assert_eq!(s.next_tick_ms.map(u64::from), app.left());
        }
        app.start_job();
        let s = app.send(Input::JobPaused(true));
        assert_eq!(s.next_tick_ms, None);
        assert_eq!(app.send(Input::Edge(Some(Side::Right))).next_tick_ms, None);
    }
}

/// The first `JobProgress` of a job always redraws, also when the pose it leaves looks the same
/// (files still hovering while a job starts from the menu).
#[test]
fn the_first_progress_of_a_job_redraws() {
    let scanning = Input::JobProgress { fraction: None, verifying: false };
    for motion in MOTIONS {
        let mut app = App::new(motion);
        app.wait(500);
        assert!(app.send(scanning).redraw, "{motion:?}: from Sit");
        assert!(!app.send(scanning).redraw, "{motion:?}: the second one");

        let mut app = App::new(motion);
        app.send(hover(true));
        app.finish_burst();
        let before = app.pose();
        assert!(app.send(scanning).redraw, "{motion:?}: under a hover");
        assert_eq!(app.pose(), before);
        assert!(!app.send(scanning).redraw);
    }
}

/// A timer may fire late. Progress that arrives after a burst has ended but before that burst's
/// last tick draws the burst's last frame.
#[test]
fn progress_before_a_late_tick_draws_the_last_frame() {
    let scanning = Input::JobProgress { fraction: None, verifying: false };
    for motion in [Motion::Full, Motion::Reduced] {
        let mut app = App::new(motion);
        app.send(hover(true));
        app.finish_burst();
        app.send(Input::Dropped);
        app.send(scanning);
        // Every tick of the gulp but the last one, which is late.
        app.wait(Burst::Gulp.length() - u64::from(BURST_TICK));
        assert!(app.anim.burst.is_some());
        assert_ne!(app.pose().scale, (1.0, 1.0), "{motion:?}: mid-rebound");
        app.now += u64::from(BURST_TICK) + 5;
        let s = app.send(scanning);
        assert!(s.redraw, "{motion:?}: the last frame of the gulp");
        assert!(!is_burst(s));
        assert_eq!(app.pose().scale, (1.0, 1.0));
        assert_eq!(app.pose(), Pose::rest(Mood::KneadA));
        // The late tick, had it already been on its way, finds nothing to draw.
        let late = app.anim.input(Input::Tick, app.now);
        assert!(!late.redraw, "{motion:?}: the late tick");
    }
}

/// A shrug is a result like any other: after its pose it is held for ten minutes from the
/// `JobDone`, with the pill, and then Loaf sleeps.
#[test]
fn shrug_result_is_held_10_min() {
    for motion in MOTIONS {
        let mut app = App::new(motion);
        app.start_job();
        app.wait(1_000);
        app.ambient.clear();
        app.send(done(Some(0), false));
        let finished = app.now;
        app.wait(ONE_SHOT);
        assert_eq!(app.mood(), Mood::Sit, "{motion:?}");
        assert_eq!(app.pose().pill, Some(Pill::AboutZero));
        assert_eq!(app.pose().badge, Badge::None);
        assert_eq!(app.deadline, Some(finished + RESULT_HOLD), "{motion:?}");
        assert_eq!(app.last.tolerance_ms, 60_000);
        app.wait(599_000 - ONE_SHOT);
        assert_eq!(app.now, finished + 599_000);
        assert_eq!(app.mood(), Mood::Sit, "{motion:?}: still held at 599 s");
        assert_eq!(app.pose().pill, Some(Pill::AboutZero));
        assert_eq!(app.anim.tray(), (TrayState::Done, None));
        app.wait(1_000);
        assert_eq!(app.mood(), Mood::Sleep, "{motion:?}");
        assert_eq!(app.pose().pill, None);
        assert_eq!(app.anim.tray(), (TrayState::Idle, None));
        assert_eq!(app.deadline, None);
        // Two wakes in ten minutes: the end of the shrug and the end of the hold.
        assert_eq!(app.ambient, [finished + ONE_SHOT, finished + RESULT_HOLD]);
    }
}

/// A warning never disappears by a timeout: with or without savings it stays on Loaf and in the
/// tray, with no timer, until the user acts.
#[test]
fn a_warning_stays_until_the_user_acts() {
    type Act = fn(&mut App);
    let acknowledge: Act = |app| {
        app.send(Input::Acknowledge);
    };
    let click: Act = |app| {
        app.send(Input::Click);
    };
    let drop: Act = |app| {
        app.send(Input::Dropped);
    };
    let job: Act = |app| {
        app.send(progress(0.0));
    };
    for motion in MOTIONS {
        for saved in [Some(30), Some(0), None] {
            for clear in [acknowledge, click, drop, job] {
                let mut app = App::new(motion);
                app.start_job();
                app.send(done(saved, true));
                assert_eq!(app.pose().badge, Badge::Warn);
                assert_eq!(app.anim.tray(), (TrayState::Warn, None));
                app.wait(3_600_000);
                let what = format!("{motion:?} {saved:?}");
                let pose = app.pose();
                assert_eq!(pose.badge, Badge::Warn, "{what}: after an hour");
                assert_eq!(app.anim.tray(), (TrayState::Warn, None), "{what}");
                let (mood, pill) = match saved {
                    Some(0) => (Mood::Sit, Pill::AboutZero),
                    Some(p) => (Mood::Loaf, Pill::Saved(p)),
                    None => (Mood::Loaf, Pill::Check),
                };
                assert_eq!((pose.mood, pose.pill), (mood, Some(pill)), "{what}");
                assert_eq!(app.deadline, None, "{what}: held with no timer");
                // Looking is not acting: the pointer and a drag that leaves again change nothing.
                app.send(Input::PointerMove { x: 0.4, y: 0.4 });
                app.send(Input::PointerLeave);
                app.send(hover(true));
                app.send(Input::DropLeave);
                app.wait(3_600_000);
                assert_eq!(app.pose().badge, Badge::Warn, "{what}");
                assert_eq!(app.anim.tray().0, TrayState::Warn, "{what}");

                clear(&mut app);
                assert_eq!(app.pose().badge, Badge::None, "{what}");
                assert_eq!(app.pose().pill, None, "{what}");
                assert_ne!(app.anim.tray().0, TrayState::Warn, "{what}");
            }
        }
        // After the acknowledgement Loaf is back in Sit and sleeps 60 s later.
        let mut app = App::new(motion);
        app.start_job();
        app.send(done(Some(0), true));
        app.wait(3_600_000);
        app.send(Input::Acknowledge);
        let last_input = app.now;
        assert_eq!(app.mood(), Mood::Sit);
        assert_eq!(app.anim.tray(), (TrayState::Idle, None));
        app.wait(SLEEP_AFTER);
        assert_eq!(app.slept_at, Some(last_input + SLEEP_AFTER), "{motion:?}");
    }
}

/// After a cancel the app feeds `JobDone { None, false }` and then `Acknowledge`.
#[test]
fn cancel_returns_to_sit_with_no_pill() {
    for motion in MOTIONS {
        let mut app = App::new(motion);
        app.start_job();
        app.send(Input::Queue(2));
        app.send(done(None, false));
        let s = app.send(Input::Acknowledge);
        assert!(s.redraw);
        assert!(!is_burst(s), "{motion:?}: no burst from an acknowledgement");
        assert_eq!(app.pose(), Pose::rest(Mood::Sit), "{motion:?}");
        assert_eq!(app.anim.tray(), (TrayState::Idle, None));
        app.fall_asleep();
    }
}

#[test]
fn extraction_shows_a_tick() {
    let mut app = App::new(Motion::Reduced);
    app.start_job();
    app.send(done(None, false));
    assert_eq!(app.pose().pill, Some(Pill::Check));
}

#[test]
fn shrug_when_nothing_was_saved() {
    for motion in MOTIONS {
        let mut app = App::new(motion);
        app.start_job();
        app.wait(1_000);
        let s = app.send(done(Some(0), false));
        assert_eq!(app.mood(), Mood::Shrug);
        assert_eq!(app.pose().pill, Some(Pill::AboutZero));
        let ms = u64::from(s.next_tick_ms.unwrap());
        assert!((1_000..=ONE_SHOT).contains(&ms), "{ms}");
        app.wait(ms);
        assert_eq!(app.mood(), Mood::Sit, "{motion:?}");
        assert_eq!(app.pose().pill, Some(Pill::AboutZero), "the result stays");
        app.send(Input::Acknowledge);
        assert_eq!(app.pose(), Pose::rest(Mood::Sit));
        app.fall_asleep();
    }
}

#[test]
fn failure_is_sad_and_still() {
    for motion in MOTIONS {
        let mut app = App::new(motion);
        app.start_job();
        let s = app.send(Input::JobFailed);
        assert_eq!(app.mood(), Mood::Sad);
        assert_eq!(app.pose().badge, Badge::Error);
        assert_eq!(app.anim.tray().0, TrayState::Error);
        assert_eq!(s.next_tick_ms, None);
        app.send(Input::Click);
        app.finish_burst();
        assert_ne!(app.mood(), Mood::Sad);
    }
}

#[test]
fn paused_is_still() {
    for motion in MOTIONS {
        let mut app = App::new(motion);
        app.start_job();
        let s = app.send(Input::JobPaused(true));
        assert!(s.redraw);
        assert_eq!(app.mood(), Mood::Paused);
        assert_eq!(s.next_tick_ms, None);
        assert_eq!(app.anim.tray().0, TrayState::Paused);
        app.wait(10_000);
        let s = app.send(Input::JobPaused(false));
        assert!(matches!(app.mood(), Mood::KneadA | Mood::KneadB));
        assert_eq!(s.next_tick_ms.is_some(), motion != Motion::Minimal);
    }
}

#[test]
fn queue_badge_without_a_tick() {
    for motion in MOTIONS {
        let mut app = App::new(motion);
        app.start_job();
        let before = app.deadline;
        let s = app.send(Input::Queue(2));
        assert!(s.redraw);
        assert_eq!(app.pose().badge, Badge::Queue(2));
        assert_eq!(app.deadline, before);
    }
}

#[test]
fn carried_and_put_down() {
    for motion in MOTIONS {
        let mut app = App::new(motion);
        app.wait(2_000);
        let s = app.send(Input::DragStart);
        assert_eq!(app.mood(), Mood::Carried);
        assert_eq!(is_burst(s), motion != Motion::Minimal);
        app.finish_burst();
        assert_eq!(app.deadline, None, "{motion:?}: carried is still");
        app.wait(5_000);
        app.send(Input::DragEnd);
        assert_eq!(app.mood(), Mood::Sit);
        app.finish_burst();
        app.fall_asleep();
    }
}

#[test]
fn files_over_loaf() {
    for motion in MOTIONS {
        let mut app = App::new(motion);
        let s = app.send(hover(true));
        assert_eq!(app.mood(), Mood::Alert);
        assert_eq!(app.pose().pill, Some(Pill::Count(3)));
        assert_eq!(is_burst(s), motion != Motion::Minimal);
        app.finish_burst();
        assert_eq!(app.deadline, None);
        // OLE repeats the hover while the files move: nothing new.
        let s = app.send(hover(true));
        assert!(!s.redraw && s.next_tick_ms.is_none());
        app.send(hover(false));
        assert_eq!(app.mood(), Mood::Refuse);
        app.send(Input::DropLeave);
        assert_eq!(app.mood(), Mood::Sit);
        app.finish_burst();
        app.fall_asleep();
    }
}

/// Archives over Loaf show the unpack glyph; anything else shows how many items there are.
#[test]
fn archives_over_loaf_show_the_unpack_pill() {
    let over = |accept: bool, unpack: bool| Input::DropHover { accept, count: 2, unpack };
    for motion in MOTIONS {
        let mut app = App::new(motion);
        let s = app.send(over(true, true));
        assert!(s.redraw);
        assert_eq!(app.mood(), Mood::Alert);
        assert_eq!(app.pose().pill, Some(Pill::Unpack), "{motion:?}");
        app.finish_burst();
        assert_eq!(app.deadline, None);
        // The same hover again changes nothing; other files joining the drag do.
        let s = app.send(over(true, true));
        assert!(!s.redraw && s.next_tick_ms.is_none());
        let s = app.send(over(true, false));
        assert!(s.redraw, "{motion:?}: the pill changes");
        assert!(!is_burst(s), "the hover was already there");
        assert_eq!(app.pose().pill, Some(Pill::Count(2)));
        assert!(app.send(over(true, true)).redraw);
        assert_eq!(app.pose().pill, Some(Pill::Unpack));
        // Nothing that can be taken: no pill, whatever the flag says.
        app.send(over(false, true));
        assert_eq!(app.mood(), Mood::Refuse);
        assert_eq!(app.pose().pill, None);
        app.send(Input::DropLeave);
        assert_eq!(app.pose(), Pose::rest(Mood::Sit));
        // A held result comes back when the archives leave.
        app.start_job();
        app.send(done(Some(12), false));
        app.send(over(true, true));
        assert_eq!(app.pose().pill, Some(Pill::Unpack));
        app.send(Input::DropLeave);
        assert_eq!(app.pose().pill, Some(Pill::Saved(12)));
    }
}

#[test]
fn drop_gulps_then_kneads() {
    for motion in MOTIONS {
        let mut app = App::new(motion);
        app.send(hover(true));
        app.finish_burst();
        let s = app.send(Input::Dropped);
        assert!(s.redraw);
        if motion == Motion::Minimal {
            assert_eq!(app.mood(), Mood::Sit);
            assert!(!is_burst(s));
        } else {
            assert_eq!(app.mood(), Mood::Gulp);
            assert!(is_burst(s));
            app.wait(100);
            assert_ne!(app.pose().scale, (1.0, 1.0), "rebound");
        }
        app.send(Input::JobProgress { fraction: None, verifying: false });
        app.finish_burst();
        assert!(matches!(app.mood(), Mood::KneadA | Mood::KneadB));
        assert_eq!(app.pose().progress, None, "scanning");
    }
}

#[test]
fn boop() {
    for motion in MOTIONS {
        let mut app = App::new(motion);
        app.wait(2_000);
        let s = app.send(Input::Click);
        assert!(s.redraw);
        assert_eq!(app.mood(), Mood::Petted);
        if motion == Motion::Minimal {
            assert_eq!(app.pose().scale, (1.0, 1.0));
        } else {
            app.wait(70);
            let (sx, sy) = app.pose().scale;
            assert!(sx > 1.05 && sy < 0.9, "squash {sx} {sy}");
        }
        app.finish_burst();
        assert_eq!(app.mood(), Mood::Petted);
        let left = app.left().unwrap();
        assert!(left <= ONE_SHOT, "{left}");
        app.wait(left);
        assert_eq!(app.mood(), Mood::Sit, "{motion:?}");
        app.fall_asleep();
    }
}

#[test]
fn petting_and_the_heart() {
    for motion in MOTIONS {
        let mut app = App::new(motion);
        app.wait(2_000);
        app.pet(2, 150);
        assert_eq!(app.mood(), Mood::Sit, "two reversals are not petting");
        app.pet(1, 150);
        assert_eq!(app.mood(), Mood::Petted, "{motion:?}: third reversal");
        assert_eq!(app.pose().extra, Extra::None);
        app.pet(1, 150);
        assert_eq!(app.pose().extra, Extra::None, "fourth stroke");
        app.pet(1, 150);
        assert_eq!(app.pose().extra, Extra::Heart, "{motion:?}: fifth stroke");
        app.finish_burst();
        let left = app.left().unwrap();
        assert!(left <= ONE_SHOT, "{left}");
        app.wait(left);
        assert_eq!(app.mood(), Mood::Sit);
        assert_eq!(app.pose().extra, Extra::None);
        app.send(Input::PointerLeave);
        app.fall_asleep();
    }
}

#[test]
fn slow_strokes_are_not_petting() {
    for motion in MOTIONS {
        let mut app = App::new(motion);
        app.pet(6, 600);
        assert_eq!(app.mood(), Mood::Sit, "{motion:?}");
    }
}

#[test]
fn seven_clicks_roll() {
    for motion in MOTIONS {
        let mut app = App::new(motion);
        let mut rolled = false;
        for _ in 0..7 {
            app.send(Input::Click);
            for _ in 0..12 {
                app.wait(16);
                rolled |= matches!(app.pose().extra, Extra::Roll(_));
            }
        }
        assert_eq!(rolled, motion != Motion::Minimal, "{motion:?}");
        app.finish_burst();
        if motion == Motion::Minimal {
            assert_eq!(app.mood(), Mood::Petted, "the click itself still boops");
        } else {
            assert_eq!(app.mood(), Mood::Sit, "{motion:?}: Sit after the roll");
        }
        // Clicks spread over more than 2 s do not roll.
        let mut app = App::new(motion);
        for _ in 0..7 {
            app.send(Input::Click);
            app.wait(400);
            assert!(!matches!(app.pose().extra, Extra::Roll(_)));
        }
    }
}

#[test]
fn tuck_and_untuck() {
    let wake: [Input; 6] = [
        Input::Click,
        Input::PointerMove { x: 0.5, y: 0.5 },
        Input::DragStart,
        hover(true),
        Input::Acknowledge,
        progress(0.3),
    ];
    for motion in MOTIONS {
        for input in wake {
            let mut app = App::new(motion);
            // Awake at an edge: nothing changes and no timer is added.
            let before = app.deadline;
            let s = app.send(Input::Edge(Some(Side::Left)));
            assert_eq!(app.deadline, before);
            assert!(!s.redraw);
            assert_eq!(app.pose().extra, Extra::None);
            app.fall_asleep();
            assert_eq!(app.pose().extra, Extra::Tuck(Side::Left));
            let s = app.send(Input::Edge(Some(Side::Top)));
            assert!(s.redraw && s.next_tick_ms.is_none());
            assert_eq!(app.pose().extra, Extra::Tuck(Side::Top));
            let s = app.send(Input::Edge(None));
            assert!(s.redraw && s.next_tick_ms.is_none());
            assert_eq!(app.pose(), Pose::rest(Mood::Sleep));
            app.send(Input::Edge(Some(Side::Bottom)));
            let s = app.send(input);
            assert!(s.redraw, "{input:?}");
            assert!(!matches!(app.pose().extra, Extra::Tuck(_)), "{input:?}");
            assert_ne!(app.mood(), Mood::Sleep);
            if input == Input::Click && motion != Motion::Minimal {
                app.wait(48);
                assert_ne!(app.pose().scale, (1.0, 1.0), "un-tuck stretch");
            }
        }
    }
}

#[test]
fn suspend_stops_everything() {
    for motion in MOTIONS {
        let mut app = App::new(motion);
        app.start_job();
        let s = app.send(Input::Suspend(true));
        assert_eq!(s, QUIET);
        for input in [
            Input::Tick,
            progress(0.5),
            Input::Click,
            Input::Queue(3),
            Input::Edge(Some(Side::Right)),
            done(Some(50), false),
        ] {
            app.wait(1_000);
            assert_eq!(app.send(input), QUIET, "{input:?}");
        }
        let s = app.send(Input::Suspend(false));
        assert!(s.redraw);
        assert_eq!(app.mood(), Mood::Loaf);
        assert_eq!(s.next_tick_ms.map(u64::from), app.left());
    }
}

/// Rule 5: every interaction changes the pose visibly; with Minimal at once, to the end pose.
#[test]
fn every_interaction_is_visible() {
    type Setup = fn(&mut App);
    let idle: Setup = |app| app.wait(2_000);
    let asleep: Setup = |app| app.fall_asleep();
    let tucked: Setup = |app| {
        app.send(Input::Edge(Some(Side::Right)));
        app.fall_asleep();
    };
    let petted: Setup = |app| {
        app.send(Input::Click);
        app.finish_burst();
    };
    let working: Setup = |app| app.start_job();
    let paused: Setup = |app| {
        app.start_job();
        app.send(Input::JobPaused(true));
    };
    let result: Setup = |app| {
        app.start_job();
        app.send(done(Some(40), false));
        app.finish_burst();
    };
    let hovering: Setup = |app| {
        app.send(hover(true));
        app.finish_burst();
    };
    let carried: Setup = |app| {
        app.send(Input::DragStart);
        app.finish_burst();
    };
    let six_clicks: Setup = |app| {
        for _ in 0..6 {
            app.send(Input::Click);
            app.wait(150);
        }
    };
    let cases: [(&str, Setup, Input); 13] = [
        ("boop", idle, Input::Click),
        ("boop asleep", asleep, Input::Click),
        ("un-tuck", tucked, Input::Click),
        ("boop again", petted, Input::Click),
        ("boop while working", working, Input::Click),
        ("boop while paused", paused, Input::Click),
        ("click the result", result, Input::Click),
        ("roll", six_clicks, Input::Click),
        ("pick up", idle, Input::DragStart),
        ("put down", carried, Input::DragEnd),
        ("files over", idle, hover(true)),
        ("files leave", hovering, Input::DropLeave),
        ("drop", hovering, Input::Dropped),
    ];
    for motion in MOTIONS {
        for (name, setup, input) in cases {
            let mut app = App::new(motion);
            setup(&mut app);
            let before = app.pose();
            let s = app.send(input);
            let at_once = app.pose();
            if motion == Motion::Minimal {
                assert!(s.redraw && at_once != before, "Minimal {name}: {before:?}");
                assert_eq!(at_once.scale, (1.0, 1.0), "Minimal {name}");
                assert!(!matches!(at_once.extra, Extra::Roll(_)), "Minimal {name}");
                assert!(!is_burst(s), "Minimal {name}");
                continue;
            }
            let mut seen = s.redraw && at_once != before;
            for _ in 0..19 {
                app.wait(16);
                seen |= app.pose() != before;
            }
            assert!(seen, "{motion:?} {name}");
        }
        // Petting strokes, during a job too.
        for working in [false, true] {
            let mut app = App::new(motion);
            if working {
                app.start_job();
            }
            app.pet(2, 120);
            let before = app.pose();
            let x = 1.0 - app.anim.pointer_x.unwrap();
            app.wait(120);
            let s = app.send(Input::PointerMove { x, y: 0.5 });
            assert!(s.redraw && app.pose() != before, "{motion:?} petting");
            if !working {
                assert_eq!(app.mood(), Mood::Petted);
            }
        }
    }
}

#[test]
fn no_burst_from_work_or_system_inputs() {
    // The `App` check fails on any burst those inputs start; here each one is fed in states where
    // a burst would be most tempting.
    for motion in MOTIONS {
        let mut app = App::new(motion);
        for input in [
            Input::Tick,
            progress(0.0),
            progress(0.5),
            Input::JobPaused(true),
            Input::JobPaused(false),
            Input::Queue(4),
            done(Some(20), false),
            Input::Edge(Some(Side::Left)),
            Input::Suspend(true),
            Input::Suspend(false),
            progress(0.1),
            Input::JobFailed,
        ] {
            app.wait(500);
            let s = app.send(input);
            assert!(!is_burst(s), "{motion:?}: {input:?}");
        }
    }
}

#[test]
fn set_motion_takes_effect() {
    let mut app = App::new(Motion::Full);
    app.start_job();
    app.anim.set_motion(Motion::Minimal);
    let s = app.send(progress(0.5));
    assert_eq!(s.next_tick_ms, None);
    app.anim.set_motion(Motion::Reduced);
    let s = app.send(progress(0.6));
    assert_eq!(s.tolerance_ms, 250);
}

/// Random inputs at random times; `App::check` holds every rule on every result, and Loaf always
/// goes quiet in the end.
#[test]
fn fuzz() {
    let mut rng = 0x2545_F491u32;
    let mut next = move || {
        rng ^= rng << 13;
        rng ^= rng >> 17;
        rng ^= rng << 5;
        rng
    };
    for motion in MOTIONS {
        for seed in 1..=40 {
            let mut app = App::seeded(motion, seed);
            if seed % 2 == 0 {
                app.jitter = Some(seed * 7919);
            }
            for _ in 0..400 {
                let r = next();
                let f = (r >> 8) as f32 / (1u32 << 24) as f32;
                // Ticks come only from the timer, in `wait`.
                let input = match r % 22 {
                    0..=4 => Input::PointerMove {
                        x: if r % 97 == 0 { f32::NAN } else { f * 1.2 - 0.1 },
                        y: f,
                    },
                    5 => Input::PointerLeave,
                    6 | 7 => Input::Click,
                    8 => Input::DragStart,
                    9 => Input::DragEnd,
                    10 => Input::DropHover {
                        accept: r & 0x100 != 0,
                        count: r >> 20,
                        unpack: r & 0x200 != 0,
                    },
                    11 => Input::DropLeave,
                    12 => Input::Dropped,
                    13 | 14 => Input::JobProgress {
                        fraction: (r & 0x400 != 0).then_some(f),
                        verifying: r & 0x800 != 0,
                    },
                    15 => done((r & 0x400 != 0).then_some((r >> 24) as u8), r & 0x800 != 0),
                    16 => Input::JobFailed,
                    17 => Input::JobPaused(r & 0x100 != 0),
                    18 => Input::Queue((r >> 24) as u8),
                    19 => Input::Acknowledge,
                    20 => Input::Suspend(r & 0x300 == 0),
                    _ => Input::Edge(match (r >> 8) % 5 {
                        0 => None,
                        1 => Some(Side::Left),
                        2 => Some(Side::Right),
                        3 => Some(Side::Top),
                        _ => Some(Side::Bottom),
                    }),
                };
                app.send(input);
                let wait = match next() % 10 {
                    0..=5 => u64::from(next() % 400),
                    6..=8 => u64::from(next() % 6_000),
                    _ => u64::from(next() % 700_000),
                };
                app.wait(wait);
            }
            for input in [
                Input::Suspend(false),
                Input::DragEnd,
                Input::DropLeave,
                Input::PointerLeave,
                done(Some(30), false),
            ] {
                app.send(input);
            }
            app.wait(RESULT_HOLD + 120_000);
            assert_eq!(app.deadline, None, "{motion:?} seed {seed}: still ticking");
            assert_eq!(app.mood(), Mood::Sleep);
        }
    }
}
