//! Loaf's state machine. Inputs and the time come in; a pose and one timer request go out.
//! No clock, no timers, no allocation.

use crate::{Badge, Extra, Input, Mood, Motion, Pill, Pose, Schedule, Side, TrayState};

/// Ticks of a reaction burst.
const BURST_TICK: u32 = 16;
const BURST_TOLERANCE: u32 = 8;
const SLEEP_AFTER: u64 = 60_000;
/// A result stays this long after its `JobDone`, or after the user's last input since.
const RESULT_HOLD: u64 = 600_000;
/// Petted, the glow after a boop, and the shrug.
const ONE_SHOT: u64 = 4_000;
const BLINK: u64 = 80;
const BLINK_MIN: u64 = 4_000;
const BLINK_MAX: u64 = 9_000;
/// Ambient wakes outside a job are at least this far apart.
const AMBIENT_GAP: u64 = 4_000;
/// A long one-shot that is due within this is handled now, so no schedule below a second is
/// ever returned for it.
const EARLY: u64 = 1_000;
const PET_WINDOW: u64 = 1_000;
const ROLL_WINDOW: u64 = 2_000;
const ROLL_CLICKS: usize = 7;
/// Pointer travel (canvas fraction) that counts as a direction for petting.
const STROKE_STEP: f32 = 0.01;
/// With Reduced and Minimal, progress redraws when the ring moved by this much of a turn since the
/// last frame, and that frame is at least `RING_GAP` old. With Full the knead step draws the ring,
/// and progress draws it only when no frame at all has been drawn for `RING_FALLBACK`: while Loaf
/// is carried, while files hover, or while knead timers fire too late to step.
const RING_STEP: f32 = 1.0 / 64.0;
const RING_GAP: u64 = 250;
const RING_FALLBACK: u64 = 500;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Base {
    Sleep,
    Sit,
    Working,
    Done,
    /// The shrug pose of a result that saved nothing.
    Shrug,
    /// That result after the shrug: sitting, with the pill still shown.
    Held,
    Sad,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Burst {
    /// The drop: squash and rebound.
    Gulp,
    /// A click: quick squash.
    Boop,
    /// Files came over Loaf: pop into Alert or Refuse.
    Hover,
    /// The user picked Loaf up.
    Lift,
    /// The user put Loaf down.
    Land,
    /// Out of the edge tuck.
    Untuck,
    /// Seven clicks: one turn.
    Roll,
    /// A petting stroke that changes something (the start, the heart).
    Nuzzle,
}

impl Burst {
    /// Whole 16 ms ticks, short enough that the last tick lands within 300 ms of the input even
    /// when every tick fires late by its whole tolerance.
    fn length(self) -> u64 {
        match self {
            Burst::Gulp | Burst::Boop | Burst::Land | Burst::Untuck => 240,
            Burst::Hover | Burst::Lift => 160,
            Burst::Roll => 272,
            Burst::Nuzzle => 192,
        }
    }
}

/// What the next wake is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Wake {
    Burst,
    BlinkClose,
    Glow,
    Knead,
    Shrug,
    Hold,
    Blink,
    Sleep,
}

pub struct Anim {
    motion: Motion,
    rng: u32,
    started: bool,
    now: u64,
    base: Base,

    job: bool,
    paused: bool,
    progress: Option<f32>,
    verifying: bool,
    queue: u8,
    knead_b: bool,
    knead_due: u64,

    pill: Option<Pill>,
    warn: bool,
    /// End of the shrug pose.
    shrug_until: u64,
    /// End of the result hold.
    hold_until: u64,

    /// Files over Loaf: whether they can be taken, how many, and whether all are archives.
    hover: Option<(bool, u32, bool)>,
    carried: bool,
    glow_until: Option<u64>,
    strokes: u8,
    /// Minimal motion: a click that changes nothing else tilts the head instead.
    tap: bool,

    look: (f32, f32),
    pointer_x: Option<f32>,
    dir: i8,
    reversals: [Option<u64>; 3],
    clicks: [Option<u64>; ROLL_CLICKS],

    last_active: u64,
    last_wake: u64,
    blink_at: Option<u64>,
    blink_close: Option<u64>,
    burst: Option<(Burst, u64)>,
    edge: Option<Side>,
    suspended: bool,
    shown: Pose,
    /// When `shown` was drawn.
    drawn_at: u64,
}

impl Anim {
    pub fn new(motion: Motion, seed: u32) -> Self {
        Anim {
            motion,
            rng: if seed == 0 { 0x9E37_79B9 } else { seed },
            started: false,
            now: 0,
            base: Base::Sit,
            job: false,
            paused: false,
            progress: None,
            verifying: false,
            queue: 0,
            knead_b: false,
            knead_due: 0,
            pill: None,
            warn: false,
            shrug_until: 0,
            hold_until: 0,
            hover: None,
            carried: false,
            glow_until: None,
            strokes: 0,
            tap: false,
            look: (0.0, 0.0),
            pointer_x: None,
            dir: 0,
            reversals: [None; 3],
            clicks: [None; ROLL_CLICKS],
            last_active: 0,
            last_wake: 0,
            blink_at: None,
            blink_close: None,
            burst: None,
            edge: None,
            suspended: false,
            shown: Pose::rest(Mood::Sit),
            drawn_at: 0,
        }
    }

    pub fn set_motion(&mut self, motion: Motion) {
        self.motion = motion;
        self.knead_due = self.now + self.knead_period();
        if motion == Motion::Minimal {
            self.burst = None;
        }
        if motion != Motion::Full {
            self.blink_close = None;
        }
        self.plan_blink(self.now);
    }

    /// Feeds one input. The caller arms exactly one timer from the result, or kills it on None.
    pub fn input(&mut self, input: Input, now_ms: u64) -> Schedule {
        let now = now_ms.max(self.now);
        self.now = now;
        if !self.started {
            self.started = true;
            self.last_active = now;
            self.last_wake = now;
            self.plan_blink(now);
        }
        let tick = input == Input::Tick;
        // Wakes due now are measured from the previous wake; later ones from this one.
        self.settle(now, tick);
        if tick {
            self.last_wake = now;
        }
        let before = self.pose(now);
        let force = self.apply(input, now);
        self.settle(now, false);

        if self.suspended {
            return Schedule { redraw: false, next_tick_ms: None, tolerance_ms: 0 };
        }
        let pose = self.pose(now);
        // While a job runs, every frame draws the ring where it is now. The ring alone asks for a
        // frame with Reduced and Minimal at most once per `RING_GAP`; with Full, where the knead
        // step draws it, only when no frame at all was drawn for `RING_FALLBACK`.
        let ring_gap = if self.motion == Motion::Full { RING_FALLBACK } else { RING_GAP };
        let ring_frame = matches!(input, Input::JobProgress { .. })
            && now - self.drawn_at >= ring_gap
            && moved(self.shown.progress, pose.progress);
        let differs = |old: &Pose| {
            let ring = if self.job { old.progress } else { pose.progress };
            Pose { progress: ring, ..pose } != *old
        };
        // Between a burst's own ticks, an input redraws only what it changed itself; the next
        // tick draws the rest.
        let redraw = force
            || ring_frame
            || if !tick && self.burst.is_some() { differs(&before) } else { differs(&self.shown) };
        if redraw {
            self.shown = pose;
            self.drawn_at = now;
        }
        let (next_tick_ms, tolerance_ms) = match self.pending() {
            Some((wake, at)) => {
                let tolerance = match wake {
                    Wake::Burst => BURST_TOLERANCE,
                    Wake::BlinkClose => 16,
                    Wake::Knead => self.knead_tolerance(),
                    Wake::Glow | Wake::Shrug => 500,
                    Wake::Hold => 60_000,
                    Wake::Blink | Wake::Sleep => 2_000,
                };
                let ms = match wake {
                    Wake::Burst => BURST_TICK,
                    _ => at.saturating_sub(now).clamp(1, u64::from(u32::MAX)) as u32,
                };
                (Some(ms), tolerance)
            }
            None => (None, 0),
        };
        Schedule { redraw, next_tick_ms, tolerance_ms }
    }

    pub fn pose(&self, now_ms: u64) -> Pose {
        let mut pose = Pose::rest(self.base_mood());
        pose.look = self.look;
        if self.job {
            pose.progress = self.progress;
            pose.verifying = self.verifying;
        }
        pose.pill = self.pill;
        pose.badge = if self.base == Base::Sad {
            Badge::Error
        } else if self.warn && self.pill.is_some() {
            Badge::Warn
        } else if self.job && self.queue > 0 {
            Badge::Queue(self.queue)
        } else {
            Badge::None
        };
        if self.carried {
            pose.mood = Mood::Carried;
        } else if let Some((accept, count, unpack)) = self.hover {
            if accept {
                pose.mood = Mood::Alert;
                pose.pill = Some(if unpack {
                    Pill::Unpack
                } else {
                    Pill::Count(count.min(u32::from(u16::MAX)) as u16)
                });
            } else {
                pose.mood = Mood::Refuse;
            }
        } else if self.glow_until.is_some() {
            pose.mood = Mood::Petted;
            if self.strokes >= 5 {
                pose.extra = Extra::Heart;
            }
        }
        if let Some((burst, start)) = self.burst {
            let t = now_ms.saturating_sub(start) as f32;
            let len = burst.length() as f32;
            match burst {
                Burst::Gulp => {
                    if t < 90.0 {
                        pose.mood = Mood::Gulp;
                    } else {
                        let k = ease((t - 90.0) / (len - 90.0));
                        pose.scale = (0.96 + 0.04 * k, 1.07 - 0.07 * k);
                    }
                }
                Burst::Boop => {
                    if !self.job && self.glow_until.is_none() {
                        pose.mood = Mood::Petted;
                    }
                    pose.scale = bounce(t, 70.0, len, 0.86);
                }
                Burst::Nuzzle => {
                    pose.mood = Mood::Petted;
                    pose.scale = bounce(t, 90.0, len, 0.92);
                }
                Burst::Hover | Burst::Lift => {
                    let k = ease(t / len);
                    pose.scale = (1.06 - 0.06 * k, 0.88 + 0.12 * k);
                }
                Burst::Land => pose.scale = bounce(t, 80.0, len, 0.85),
                Burst::Untuck => {
                    let k = ease(t / len);
                    pose.scale = (1.1 - 0.1 * k, 0.72 + 0.28 * k);
                }
                Burst::Roll => {
                    pose.mood = Mood::Petted;
                    pose.extra = Extra::Roll((t / len).clamp(0.0, 1.0));
                }
            }
        }
        if self.tap {
            pose.lean = 0.07;
        }
        if pose.mood == Mood::Sleep
            && let Some(side) = self.edge
        {
            pose.extra = Extra::Tuck(side);
        }
        pose
    }

    pub fn tray(&self) -> (TrayState, Option<f32>) {
        if self.job {
            let state = if self.paused { TrayState::Paused } else { TrayState::Working };
            return (state, self.progress);
        }
        let state = match self.base {
            Base::Sad => TrayState::Error,
            _ if self.warn && self.pill.is_some() => TrayState::Warn,
            Base::Done | Base::Shrug | Base::Held => TrayState::Done,
            _ => TrayState::Idle,
        };
        (state, None)
    }

    fn base_mood(&self) -> Mood {
        match self.base {
            Base::Sleep => Mood::Sleep,
            Base::Sit if self.blink_close.is_some() => Mood::Blink,
            Base::Sit | Base::Held => Mood::Sit,
            Base::Working if self.paused => Mood::Paused,
            Base::Working if self.knead_b => Mood::KneadB,
            Base::Working => Mood::KneadA,
            Base::Done => Mood::Loaf,
            Base::Shrug => Mood::Shrug,
            Base::Sad => Mood::Sad,
        }
    }

    fn knead_tolerance(&self) -> u32 {
        match self.motion {
            Motion::Full => 50,
            _ => 250,
        }
    }

    fn knead_period(&self) -> u64 {
        match self.motion {
            Motion::Full => 250,
            _ => 1_000,
        }
    }

    fn random(&mut self) -> u32 {
        // xorshift32
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        x
    }

    /// Picks the next blink, or none when it would come too close to the sleep timeout.
    fn plan_blink(&mut self, now: u64) {
        self.blink_at = None;
        if self.motion != Motion::Full {
            return;
        }
        let at = now + BLINK_MIN + u64::from(self.random()) % (BLINK_MAX - BLINK_MIN + 1);
        if at + BLINK + AMBIENT_GAP <= self.last_active + SLEEP_AFTER {
            self.blink_at = Some(at);
        }
    }

    /// The next wake and its time, if any.
    fn pending(&self) -> Option<(Wake, u64)> {
        if self.suspended {
            return None;
        }
        if let Some((burst, start)) = self.burst {
            return Some((Wake::Burst, start + burst.length()));
        }
        if self.carried || self.hover.is_some() {
            return None;
        }
        if let Some(close) = self.blink_close {
            return Some((Wake::BlinkClose, close));
        }
        let gap = self.last_wake + AMBIENT_GAP;
        if let Some(until) = self.glow_until {
            return Some((Wake::Glow, until.max(gap)));
        }
        if self.job {
            let knead = !self.paused && self.motion != Motion::Minimal;
            return knead.then_some((Wake::Knead, self.knead_due));
        }
        match self.base {
            Base::Shrug => Some((Wake::Shrug, self.shrug_until.max(gap))),
            // A warning never leaves by a timeout: it waits for the user.
            Base::Done | Base::Held if self.warn => None,
            Base::Done | Base::Held => Some((Wake::Hold, self.hold_until.max(gap))),
            Base::Sit => {
                let sleep = (self.last_active + SLEEP_AFTER).max(gap);
                match self.blink_at {
                    Some(blink) if blink < sleep => Some((Wake::Blink, blink.max(gap))),
                    _ => Some((Wake::Sleep, sleep)),
                }
            }
            _ => None,
        }
    }

    /// Runs every wake that is due at `now`.
    fn settle(&mut self, now: u64, tick: bool) {
        for _ in 0..8 {
            let Some((wake, at)) = self.pending() else {
                return;
            };
            let due = match wake {
                Wake::Burst | Wake::BlinkClose => now >= at,
                // A knead step is taken on its own tick; one that is overdue by more than the
                // timer's tolerance (no timer was armed, say while files hovered) starts over.
                Wake::Knead => now >= at && (tick || now > at + u64::from(self.knead_tolerance())),
                _ => now + EARLY >= at,
            };
            if !due {
                return;
            }
            match wake {
                Wake::Burst => self.burst = None,
                Wake::BlinkClose => {
                    self.blink_close = None;
                    self.plan_blink(now);
                }
                // The end of the glow is not input: the count to sleep keeps running.
                Wake::Glow => {
                    self.glow_until = None;
                    self.strokes = 0;
                    self.tap = false;
                    if self.base == Base::Sit {
                        self.plan_blink(now);
                    }
                }
                Wake::Knead => {
                    if tick {
                        self.knead_b = !self.knead_b;
                    }
                    self.knead_due = now + self.knead_period();
                }
                Wake::Shrug => self.base = Base::Held,
                Wake::Hold => self.fall_asleep(),
                Wake::Blink => {
                    if tick {
                        self.blink_close = Some(now + BLINK);
                    } else {
                        self.plan_blink(now);
                    }
                }
                Wake::Sleep => self.fall_asleep(),
            }
        }
    }

    fn fall_asleep(&mut self) {
        self.base = Base::Sleep;
        self.pill = None;
        self.warn = false;
        self.blink_at = None;
        self.blink_close = None;
        self.look = (0.0, 0.0);
    }

    fn start(&mut self, burst: Burst, now: u64) {
        if self.motion != Motion::Minimal && !self.suspended {
            self.burst = Some((burst, now));
        }
    }

    /// A user input: Loaf wakes up and the sleep countdown starts over.
    fn touch(&mut self, now: u64) {
        if self.base == Base::Sleep {
            self.base = Base::Sit;
        }
        self.last_active = now;
        if matches!(self.base, Base::Done | Base::Shrug | Base::Held) {
            self.hold_until = now + RESULT_HOLD;
        }
        if self.blink_close.is_none() {
            self.plan_blink(now);
        }
    }

    fn clear_result(&mut self) {
        self.pill = None;
        self.warn = false;
        if matches!(self.base, Base::Done | Base::Shrug | Base::Held | Base::Sad) {
            self.base = Base::Sit;
        }
    }

    /// Records a pointer position; true when it reversed the horizontal direction.
    fn reversed(&mut self, x: f32, now: u64) -> bool {
        let Some(anchor) = self.pointer_x else {
            self.pointer_x = Some(x);
            return false;
        };
        let dx = x - anchor;
        if dx.abs() < STROKE_STEP {
            return false;
        }
        self.pointer_x = Some(x);
        let dir = if dx > 0.0 { 1 } else { -1 };
        let turned = self.dir != 0 && dir != self.dir;
        self.dir = dir;
        if turned {
            self.reversals.rotate_left(1);
            self.reversals[2] = Some(now);
        }
        turned
    }

    /// Applies one input. True when the caller must redraw whatever the pose says.
    fn apply(&mut self, input: Input, now: u64) -> bool {
        match input {
            Input::PointerMove { x, y } => {
                let (x, y) = (finite(x, 0.5), finite(y, 0.5));
                self.touch(now);
                let q = |v: f32| (v.clamp(-1.0, 1.0) * 4.0).round() / 4.0;
                self.look = (q((x - 0.5) / 0.4), q((y - 0.45) / 0.4));
                if self.reversed(x, now) {
                    self.stroke(now);
                }
            }
            Input::PointerLeave => {
                self.look = (0.0, 0.0);
                self.pointer_x = None;
                self.dir = 0;
            }
            Input::Click => {
                let tucked = self.base == Base::Sleep && self.edge.is_some();
                self.touch(now);
                self.clear_result();
                self.clicks.rotate_left(1);
                self.clicks[ROLL_CLICKS - 1] = Some(now);
                let roll = matches!(self.clicks[0], Some(t) if now - t <= ROLL_WINDOW);
                if roll && self.motion != Motion::Minimal {
                    self.clicks = [None; ROLL_CLICKS];
                    self.glow_until = None;
                    self.strokes = 0;
                    self.start(Burst::Roll, now);
                } else {
                    self.start(if tucked { Burst::Untuck } else { Burst::Boop }, now);
                    self.glow(now);
                }
            }
            Input::DragStart => {
                self.touch(now);
                self.carried = true;
                self.hover = None;
                self.start(Burst::Lift, now);
            }
            Input::DragEnd => {
                self.touch(now);
                self.carried = false;
                self.start(Burst::Land, now);
            }
            Input::DropHover { accept, count, unpack } => {
                self.touch(now);
                let hover = Some((accept, count, unpack));
                if self.hover != hover {
                    if self.hover.is_none() {
                        self.start(Burst::Hover, now);
                    }
                    self.hover = hover;
                }
            }
            Input::DropLeave => {
                self.touch(now);
                self.hover = None;
            }
            Input::Dropped => {
                self.touch(now);
                self.hover = None;
                self.glow_until = None;
                self.clear_result();
                self.start(Burst::Gulp, now);
            }
            Input::JobProgress { fraction, verifying } => {
                let fraction = fraction.map(|f| finite(f, 0.0).clamp(0.0, 1.0));
                let first = !self.job;
                if first {
                    self.job = true;
                    self.paused = false;
                    self.base = Base::Working;
                    self.pill = None;
                    self.warn = false;
                    self.glow_until = None;
                    self.strokes = 0;
                    self.tap = false;
                    self.knead_b = false;
                    self.knead_due = now + self.knead_period();
                    self.blink_close = None;
                }
                self.progress = fraction;
                self.verifying = verifying;
                // The first progress of a job always redraws.
                return first;
            }
            Input::JobDone { saved_percent, warnings } => {
                self.end_job();
                self.warn = warnings;
                self.pill = Some(match saved_percent {
                    None => Pill::Check,
                    Some(0) => Pill::AboutZero,
                    Some(p) => Pill::Saved(p.min(100)),
                });
                self.hold_until = now + RESULT_HOLD;
                if saved_percent == Some(0) {
                    self.base = Base::Shrug;
                    self.shrug_until = now + ONE_SHOT;
                } else {
                    self.base = Base::Done;
                }
            }
            Input::JobFailed => {
                self.end_job();
                self.pill = None;
                self.warn = false;
                self.base = Base::Sad;
            }
            Input::JobPaused(paused) => {
                if self.job && self.paused != paused {
                    self.paused = paused;
                    self.tap = false;
                    self.knead_due = now + self.knead_period();
                }
            }
            Input::Queue(n) => self.queue = n,
            Input::Acknowledge => {
                self.touch(now);
                self.clear_result();
            }
            Input::Suspend(on) => {
                let was = self.suspended;
                self.suspended = on;
                if on {
                    self.burst = None;
                    self.blink_close = None;
                } else if was {
                    if self.base == Base::Sit {
                        self.plan_blink(now);
                    }
                    return true;
                }
            }
            Input::Edge(side) => self.edge = side,
            Input::Tick => {}
        }
        false
    }

    fn end_job(&mut self) {
        self.job = false;
        self.paused = false;
        self.progress = None;
        self.verifying = false;
        self.glow_until = None;
        self.strokes = 0;
        self.tap = false;
    }

    /// The happy face after a boop or a stroke; while working, the knead takes a step instead.
    fn glow(&mut self, now: u64) {
        if self.job {
            if self.motion == Motion::Minimal {
                self.nudge();
            }
        } else {
            if self.motion == Motion::Minimal && self.glow_until.is_some() {
                self.tap = !self.tap;
            }
            self.glow_until = Some(now + ONE_SHOT);
        }
    }

    /// Minimal motion during a job: the one instant change an interaction makes.
    fn nudge(&mut self) {
        if self.paused {
            self.tap = !self.tap;
        } else {
            self.knead_b = !self.knead_b;
        }
    }

    /// A pointer reversal over the body. Three within a second start petting; while petting, each
    /// reversal within a second of the last one is one more stroke.
    fn stroke(&mut self, now: u64) {
        let recent = |t: Option<u64>| matches!(t, Some(t) if now - t <= PET_WINDOW);
        let petting = self.strokes > 0 && recent(self.reversals[1]);
        let three = recent(self.reversals[0]);
        if !petting && !three {
            return;
        }
        self.strokes = if petting { self.strokes.saturating_add(1) } else { 3 };
        if self.job {
            if self.motion == Motion::Minimal {
                self.nudge();
            } else {
                self.start(Burst::Nuzzle, now);
            }
            return;
        }
        self.glow_until = Some(now + ONE_SHOT);
        if !petting || self.strokes == 5 {
            self.start(Burst::Nuzzle, now);
        }
    }
}

/// Whether the ring moved by `RING_STEP` from `from` to `to`, or came or went.
fn moved(from: Option<f32>, to: Option<f32>) -> bool {
    match (from, to) {
        (Some(a), Some(b)) => (a - b).abs() >= RING_STEP,
        (None, None) => false,
        _ => true,
    }
}

fn finite(v: f32, fallback: f32) -> f32 {
    if v.is_finite() { v } else { fallback }
}

fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Squash to `low` at `at` ms, a small overshoot, then rest at `len`; volume kept roughly.
fn bounce(t: f32, at: f32, len: f32, low: f32) -> (f32, f32) {
    let over = 1.0 + (1.0 - low) * 0.35;
    let sy = if t < at {
        1.0 + (low - 1.0) * ease(t / at)
    } else {
        let mid = at + (len - at) * 0.45;
        if t < mid {
            low + (over - low) * ease((t - at) / (mid - at))
        } else {
            over + (1.0 - over) * ease((t - mid) / (len - mid))
        }
    };
    (1.0 + (1.0 - sy) * 0.6, sy)
}

#[cfg(test)]
mod tests;
