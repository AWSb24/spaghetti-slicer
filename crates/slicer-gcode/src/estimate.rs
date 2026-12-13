//! Time estimate of what the writer does not move itself: the start, end
//! and tool change G-code, and the waits for the heaters.
//!
//! The custom G-code is read after its placeholders are replaced. Moves
//! (`G0`, `G1`, `G2`, `G3`) go through the same motion model as the
//! layers ([`move_times`], with the limits of the axes and the corners of
//! [`Machine`]), with the feed rate their `F` words give (`travel_speed`
//! before the first one, in tool change G-code the feed rate of the
//! writer, in end G-code the feed rate the writer used last); `G4` waits
//! `P` milliseconds or `S` seconds, `G28` takes `homing_time`. The printer
//! comes to rest before every `G4`, `G28` and wait for a heater. Tool
//! change G-code starts where the writer left the nozzle, and the travel
//! of the writer back to the print counts with it. The first move of Z and
//! the first travel of the writer start where the start G-code left the
//! nozzle and count with it ([`Estimator::lead_in`]).
//!
//! Machine limits that the G-code sets take effect from there on, for the
//! moves of the estimate and, read from the start and the tool change
//! G-code ([`machine_after`], [`machine_after_from`]), for the layers after
//! it: `M201`, `M203`, `M204` (`P`, `T`, `S`, `R`) and `M205` (`J`, or `X`
//! and `Y` as the jerk of each axis) as the Marlin documentation describes
//! them, with Klipper `M204` and `SET_VELOCITY_LIMIT` as the Klipper
//! documentation does (see [`Machine::limit_command`] and
//! [`Machine::set_velocity_limit`]). Custom G-code starts with the
//! acceleration the writer set last ([`Estimator::writer_accel`]).
//!
//! Heaters follow their targets at `nozzle_heat_rate` and `bed_heat_rate`
//! (°C per second, the same up and down) from `ambient_temp`, also while
//! the printer moves: `M104`/`M140` set a target without waiting, so the
//! heater may be warm already when `M109`/`M190`/`M116` wait for it. A
//! wait with `S` (and `M116`) waits only for heating, one with `R` also
//! for cooling, as the Marlin documentation describes `M109` and `M190`.
//! Klipper waits as its documentation describes: `M109` and `M190` with
//! `S` for heating and cooling (not for 0, which turns the heater off;
//! no `R`, no `M116`), `SET_HEATER_TEMPERATURE` sets a target and
//! `TEMPERATURE_WAIT` waits until the temperature lies within its range.
//! A rate of 0 leaves that heater out: it is at its target at once.
//!
//! In the layers only temperature commands the writer itself writes
//! count (the temperatures of the second layer and the tool change
//! G-code); they take effect after the moves before them.

use slicer_core::Point;
use slicer_profiles::{Flavor, Settings};

use crate::{Machine, Move, move_times};

/// What G-code [`Estimator::run`] reads, and where its time goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part {
    /// Start or end G-code: moves, dwells and homing count in
    /// [`Estimator::motion`].
    StartEnd,
    /// Tool change G-code: moves, dwells and homing count in
    /// [`Estimator::toolchange`].
    ToolChange,
    /// Commands of the writer: only temperatures and tool selections
    /// count.
    Silent,
}

/// Pieces an arc (`G2`/`G3`) is divided into for its length and corners.
const ARC_PIECES: usize = 32;

/// One heater of the estimate.
#[derive(Debug, Clone, Copy)]
struct Heater {
    /// Its temperature now, in °C.
    now: f64,
    /// The temperature it is heading for, in °C.
    target: f64,
}

impl Heater {
    /// Lets `seconds` pass at `rate` °C per second (0: at once).
    fn pass(&mut self, seconds: f64, rate: f64) {
        if rate <= 0.0 {
            self.now = self.target;
        } else if self.now < self.target {
            self.now = (self.now + rate * seconds).min(self.target);
        } else {
            self.now = (self.now - rate * seconds).max(self.target);
        }
    }

    /// Seconds until it reaches its target at `rate`; cooling down counts
    /// only with `cooling`.
    fn wait(&self, rate: f64, cooling: bool) -> f64 {
        if rate <= 0.0 {
            return 0.0;
        }
        let gap = if cooling {
            (self.target - self.now).abs()
        } else {
            (self.target - self.now).max(0.0)
        };
        gap / rate
    }
}

/// One heater of the printer.
#[derive(Debug, Clone, Copy)]
enum Which {
    /// The nozzle of an extruder.
    Nozzle(usize),
    Bed,
}

/// The heater of Klipper's name `name` (`extruder`, `extruder1`, ...,
/// `heater_bed`; any case).
fn heater_named(name: Option<&str>) -> Option<Which> {
    let name = name?.to_ascii_lowercase();
    if name == "heater_bed" {
        return Some(Which::Bed);
    }
    match name.strip_prefix("extruder")? {
        "" => Some(Which::Nozzle(0)),
        number => number.parse().ok().map(Which::Nozzle),
    }
}

/// The state of the printer as far as the estimate needs it.
pub(crate) struct Estimator<'a> {
    settings: &'a Settings,
    machine: Machine,
    /// What is being read.
    part: Part,
    /// The nozzle of every extruder that a command named so far.
    nozzles: Vec<Heater>,
    bed: Heater,
    /// The selected extruder.
    tool: usize,
    /// Position of the nozzle (X, Y, Z) in mm.
    position: [f64; 3],
    /// Whether X, Y and Z are relative (`G91`).
    relative: bool,
    /// Feed rate of moves without `F`, in mm/s.
    feed: f64,
    /// Moves since the printer last came to rest.
    run: Vec<Move>,
    /// Seconds of moves, dwells and homing of the start and end G-code.
    pub(crate) motion: f64,
    /// Seconds of moves, dwells and homing of the tool change G-code.
    pub(crate) toolchange: f64,
    /// Seconds spent waiting for heaters.
    pub(crate) heating: f64,
}

impl<'a> Estimator<'a> {
    /// A cold printer at rest at the origin.
    pub(crate) fn new(settings: &'a Settings) -> Self {
        let cold = Heater {
            now: settings.ambient_temp,
            target: settings.ambient_temp,
        };
        Self {
            settings,
            machine: Machine::of(settings),
            part: Part::Silent,
            nozzles: vec![cold],
            bed: cold,
            tool: 0,
            position: [0.0; 3],
            relative: false,
            feed: settings.travel_speed,
            run: Vec::new(),
            motion: 0.0,
            toolchange: 0.0,
            heating: 0.0,
        }
    }

    /// The feed rate of moves without `F` from now on, in mm/s.
    pub(crate) fn set_feed(&mut self, feed: f64) {
        self.feed = feed;
    }

    /// The acceleration the writer set last (mm/s², if it set one and no
    /// custom G-code set one since): it holds for the custom G-code that
    /// follows until that sets its own ([`Machine::writer_accel`]).
    pub(crate) fn writer_accel(&mut self, accel: Option<f64>) {
        if let Some(accel) = accel {
            self.machine.writer_accel(accel);
        }
    }

    /// Lets `seconds` of moves, dwells or homing pass, counted for the
    /// part being read.
    fn spend(&mut self, seconds: f64) {
        match self.part {
            Part::StartEnd => self.motion += seconds,
            Part::ToolChange => self.toolchange += seconds,
            Part::Silent => {}
        }
        self.pass(seconds);
    }

    /// Lets `seconds` pass for the heaters.
    pub(crate) fn pass(&mut self, seconds: f64) {
        let rate = self.settings.nozzle_heat_rate;
        for nozzle in &mut self.nozzles {
            nozzle.pass(seconds, rate);
        }
        self.bed.pass(seconds, self.settings.bed_heat_rate);
    }

    /// Where the writer left the nozzle (`at`, if known, and `z`), with
    /// absolute positioning as the writer uses it.
    pub(crate) fn resume(&mut self, at: Option<Point>, z: f64) {
        if let Some([x, y]) = at {
            self.position = [x, y, z];
        } else {
            self.position[2] = z;
        }
        self.relative = false;
    }

    /// The travel of the writer after tool change G-code, from wherever
    /// that left the nozzle to `to` at `travel_speed`, then down or up to
    /// `z`; counted in [`Estimator::toolchange`].
    pub(crate) fn travel_back(&mut self, to: Point, z: f64) {
        self.part = Part::ToolChange;
        let feed = self.feed;
        self.feed = self.settings.travel_speed;
        self.push([to[0], to[1], self.position[2]], 0.0);
        self.push([to[0], to[1], z], 0.0);
        self.feed = feed;
        self.rest();
    }

    /// The first moves of the writer, from wherever the start G-code left
    /// the nozzle: down or up to `z`, then across to `to` (each if known),
    /// at `travel_speed`; counted in [`Estimator::motion`] with the start
    /// G-code, as the writer does not know where they start. The move of Z
    /// goes with the acceleration the start G-code leaves, the travel with
    /// the one the writer set before it (`travel_acceleration`), if it set
    /// one; where that differs, the printer comes to rest between the two,
    /// as at every change of the limits here.
    pub(crate) fn lead_in(&mut self, (z, to): (Option<f64>, Option<(Point, Option<f64>)>)) {
        self.part = Part::StartEnd;
        let feed = self.feed;
        self.feed = self.settings.travel_speed;
        if let Some(z) = z {
            self.push([self.position[0], self.position[1], z], 0.0);
        }
        if let Some(([x, y], accel)) = to {
            if let Some(accel) = accel {
                let mut next = self.machine;
                next.writer_accel(accel);
                if next != self.machine {
                    self.rest();
                    self.machine = next;
                }
            }
            self.push([x, y, self.position[2]], 0.0);
        }
        self.feed = feed;
        self.relative = false;
        self.rest();
    }

    /// Reads G-code `text` of `part`. Its moves, dwells and homing take
    /// time ([`Estimator::motion`], [`Estimator::toolchange`]) unless it is
    /// [`Part::Silent`]; temperature commands, tool selections and machine
    /// limits always count.
    pub(crate) fn run(&mut self, text: &str, part: Part) {
        self.part = part;
        let count = part != Part::Silent;
        for line in text.lines() {
            let code = line.split(';').next().unwrap_or_default().trim();
            if let Some(parameters) = extended(code, "SET_VELOCITY_LIMIT") {
                // ponytail: the printer comes to rest at every change of
                // its limits.
                self.rest();
                self.machine
                    .set_velocity_limit(&|key| parameter(parameters, key));
                continue;
            }
            if self.klipper() && self.klipper_heater(code) {
                continue;
            }
            let mut words = code.split_whitespace().filter_map(word);
            let Some((letter, number)) = words.next() else {
                continue;
            };
            let words: Vec<(char, f64)> = words.collect();
            let value = |l: char| words.iter().find(|(w, _)| *w == l).map(|&(_, v)| v);
            let is = |n: f64| number == n;
            match letter {
                'T' => self.select(number),
                'G' if is(0.0) || is(1.0) => {
                    if count {
                        self.line(&value);
                    }
                }
                'G' if is(2.0) || is(3.0) => {
                    if count {
                        self.arc(&value, is(3.0));
                    }
                }
                'G' if is(4.0) => {
                    if count {
                        let seconds =
                            value('P').map_or(0.0, |p| p / 1000.0) + value('S').unwrap_or(0.0);
                        self.rest();
                        self.spend(seconds.max(0.0));
                    }
                }
                'G' if is(28.0) => {
                    if count {
                        self.rest();
                        self.spend(self.settings.homing_time);
                    }
                    let all = !['X', 'Y', 'Z'].iter().any(|&a| value(a).is_some());
                    for (axis, name) in ['X', 'Y', 'Z'].iter().enumerate() {
                        if all || value(*name).is_some() {
                            self.position[axis] = 0.0;
                        }
                    }
                }
                'M' if is(201.0) || is(203.0) || is(204.0) || is(205.0) => {
                    self.rest();
                    self.machine.limit_command(number as u32, &value);
                }
                'G' if is(90.0) => self.relative = false,
                'G' if is(91.0) => self.relative = true,
                'G' if is(92.0) => {
                    for (axis, name) in ['X', 'Y', 'Z'].iter().enumerate() {
                        if let Some(v) = value(*name) {
                            self.position[axis] = v;
                        }
                    }
                }
                'M' if is(104.0) || is(109.0) || is(140.0) || is(190.0) => {
                    let which = if is(140.0) || is(190.0) {
                        Which::Bed
                    } else {
                        Which::Nozzle(value('T').map_or(self.tool, |t| t.max(0.0) as usize))
                    };
                    // Klipper knows only `S` and waits either way, as its
                    // documentation says M109 and M190 always wait for the
                    // temperature to settle.
                    // ponytail: a target of 0 (heater off) is assumed not
                    // to be waited for; the documentation does not say.
                    let klipper = self.klipper();
                    let target = if klipper {
                        value('S')
                    } else {
                        value('S').or(value('R'))
                    };
                    if let Some(target) = target {
                        self.heater(which).target = target;
                    }
                    if is(109.0) || is(190.0) {
                        if !klipper {
                            self.wait_for(which, value('R').is_some());
                        } else if self.heater(which).target > 0.0 {
                            self.wait_for(which, true);
                        }
                    }
                }
                'M' if is(116.0) && !self.klipper() => {
                    let rate = self.settings.nozzle_heat_rate;
                    let seconds = self
                        .nozzles
                        .iter()
                        .map(|n| n.wait(rate, false))
                        .fold(self.bed.wait(self.settings.bed_heat_rate, false), f64::max);
                    self.wait(seconds);
                }
                _ => {}
            }
        }
        self.rest();
    }

    /// The nozzle of extruder `tool`, added cold if no command named it yet.
    fn nozzle(&mut self, tool: usize) -> &mut Heater {
        // ponytail: at most 64 nozzles; higher numbers share the last.
        let tool = tool.min(63);
        while self.nozzles.len() <= tool {
            let ambient = self.settings.ambient_temp;
            self.nozzles.push(Heater {
                now: ambient,
                target: ambient,
            });
        }
        &mut self.nozzles[tool]
    }

    /// The heater `which`.
    fn heater(&mut self, which: Which) -> &mut Heater {
        match which {
            Which::Nozzle(tool) => self.nozzle(tool),
            Which::Bed => &mut self.bed,
        }
    }

    /// The rate at which heater `which` heats and cools, in °C per second.
    fn rate(&self, which: Which) -> f64 {
        match which {
            Which::Nozzle(_) => self.settings.nozzle_heat_rate,
            Which::Bed => self.settings.bed_heat_rate,
        }
    }

    /// Waits until heater `which` reaches its target; cooling down counts
    /// only with `cooling`.
    fn wait_for(&mut self, which: Which, cooling: bool) {
        let rate = self.rate(which);
        let seconds = self.heater(which).wait(rate, cooling);
        self.wait(seconds);
        let heater = self.heater(which);
        if cooling || heater.now < heater.target {
            heater.now = heater.target;
        }
    }

    /// Whether the printer runs Klipper.
    fn klipper(&self) -> bool {
        self.settings.flavor == Flavor::Klipper
    }

    /// Klipper's `SET_HEATER_TEMPERATURE HEATER=<name> [TARGET=<t>]` (sets
    /// the target, 0 without one, and does not wait) and `TEMPERATURE_WAIT
    /// SENSOR=<name> [MINIMUM=<t>] [MAXIMUM=<t>]` (waits until the
    /// temperature lies within), as the Klipper documentation describes
    /// them, for the heaters `extruder`, `extruder1`, ... and `heater_bed`.
    /// Returns whether `code` was one of them.
    // ponytail: a wait that the heater never ends, as its target lies
    // outside the range on the near side, takes no time.
    fn klipper_heater(&mut self, code: &str) -> bool {
        if let Some(parameters) = extended(code, "SET_HEATER_TEMPERATURE") {
            if let Some(which) = heater_named(text_parameter(parameters, "HEATER")) {
                self.heater(which).target = parameter(parameters, "TARGET").unwrap_or(0.0);
            }
            return true;
        }
        let Some(parameters) = extended(code, "TEMPERATURE_WAIT") else {
            return false;
        };
        let Some(which) = heater_named(text_parameter(parameters, "SENSOR")) else {
            return true;
        };
        let low = parameter(parameters, "MINIMUM").unwrap_or(f64::NEG_INFINITY);
        let high = parameter(parameters, "MAXIMUM").unwrap_or(f64::INFINITY);
        let rate = self.rate(which);
        let heater = *self.heater(which);
        let goal = heater.now.max(low).min(high);
        let (gap, way) = (goal - heater.now, heater.target - heater.now);
        if rate > 0.0 && gap * way > 0.0 && gap.abs() <= way.abs() {
            self.wait(gap.abs() / rate);
            self.heater(which).now = goal;
        }
        true
    }

    /// `T<n>`: selects extruder `n`.
    fn select(&mut self, number: f64) {
        if number >= 0.0 {
            self.tool = number as usize;
            self.nozzle(self.tool);
        }
    }

    /// Comes to rest and waits `seconds` for a heater.
    fn wait(&mut self, seconds: f64) {
        self.rest();
        self.heating += seconds;
        self.pass(seconds);
    }

    /// Finishes the moves so far: the printer comes to rest.
    fn rest(&mut self) {
        if self.run.is_empty() {
            return;
        }
        let seconds: f64 = move_times(&self.run, &self.machine).iter().sum();
        self.run.clear();
        self.spend(seconds);
    }

    /// Takes the feed rate of an `F` word and returns where the move goes.
    fn target(&mut self, value: &dyn Fn(char) -> Option<f64>) -> [f64; 3] {
        if let Some(feed) = value('F').filter(|&f| f > 0.0) {
            self.feed = feed / 60.0;
        }
        let mut to = self.position;
        for (axis, name) in ['X', 'Y', 'Z'].iter().enumerate() {
            if let Some(v) = value(*name) {
                to[axis] = if self.relative { to[axis] + v } else { v };
            }
        }
        to
    }

    /// Adds a straight move from the position to `to`, or a move of the
    /// filament only of `e` mm.
    fn push(&mut self, to: [f64; 3], e: f64) {
        let [dx, dy, dz] = [0, 1, 2].map(|i| to[i] - self.position[i]);
        let flat = (dx * dx + dy * dy).sqrt();
        let length = (flat * flat + dz * dz).sqrt();
        let (length, direction, axes) = if length > 0.0 {
            let direction = if flat > 0.0 {
                [dx / flat, dy / flat]
            } else {
                [0.0, 0.0]
            };
            let axes = [dx / length, dy / length, dz / length, e / length];
            (length, direction, axes)
        } else {
            let alone = if e < 0.0 { -1.0 } else { 1.0 };
            (e.abs(), [0.0, 0.0], [0.0, 0.0, 0.0, alone])
        };
        self.position = to;
        if length > 0.0 {
            self.run.push(Move {
                accel: None,
                direction,
                axes,
                length,
                speed: self.feed,
                tool: self.tool,
                kind: None,
                layer: 0,
                object: slicer_fdm::NO_OBJECT,
            });
        }
    }

    /// `G0`/`G1`.
    fn line(&mut self, value: &dyn Fn(char) -> Option<f64>) {
        let to = self.target(value);
        // Relative or absolute, the filament moves this far at most; with
        // absolute extrusion the writer starts every layer at 0, and custom
        // G-code moving only the filament is a retraction or a purge.
        // ponytail: an absolute `E` counts as the distance from 0.
        let e = value('E').unwrap_or(0.0);
        self.push(to, e);
    }

    /// `G2` (clockwise) or `G3` (`counter`-clockwise), around the centre
    /// `I`/`J` relative to the start or with radius `R`, divided into
    /// [`ARC_PIECES`] straight pieces; Z rises evenly.
    fn arc(&mut self, value: &dyn Fn(char) -> Option<f64>, counter: bool) {
        let from = self.position;
        let to = self.target(value);
        let centre = match (value('I'), value('J'), value('R')) {
            (None, None, Some(radius)) => {
                let (dx, dy) = (to[0] - from[0], to[1] - from[1]);
                let chord = (dx * dx + dy * dy).sqrt();
                let half = chord / 2.0;
                if chord <= 0.0 || radius.abs() < half {
                    None
                } else {
                    let h = (radius * radius - half * half).sqrt();
                    // Left of the chord for a short counter-clockwise arc.
                    let side = if counter == (radius > 0.0) { h } else { -h };
                    Some([
                        from[0] + dx / 2.0 - dy / chord * side,
                        from[1] + dy / 2.0 + dx / chord * side,
                    ])
                }
            }
            (i, j, _) if i.is_some() || j.is_some() => {
                Some([from[0] + i.unwrap_or(0.0), from[1] + j.unwrap_or(0.0)])
            }
            _ => None,
        };
        let Some(centre) = centre else {
            self.push(to, 0.0);
            return;
        };
        let a = [from[0] - centre[0], from[1] - centre[1]];
        let b = [to[0] - centre[0], to[1] - centre[1]];
        let radius = (a[0] * a[0] + a[1] * a[1]).sqrt();
        if radius <= 0.0 {
            self.push(to, 0.0);
            return;
        }
        let mut points = vec![a, b];
        while points.len() <= ARC_PIECES {
            let mut finer = Vec::with_capacity(points.len() * 2);
            for pair in points.windows(2) {
                finer.push(pair[0]);
                finer.push(arc_middle(pair[0], pair[1], radius, counter));
            }
            finer.push(b);
            points = finer;
        }
        let pieces = points.len() - 1;
        for (index, p) in points.iter().enumerate().skip(1) {
            let z = from[2] + (to[2] - from[2]) * index as f64 / pieces as f64;
            let at = if index == pieces {
                to
            } else {
                [centre[0] + p[0], centre[1] + p[1], z]
            };
            self.push(at, 0.0);
        }
    }
}

/// The middle of the arc from `a` to `b` (relative to the centre, `a`
/// `radius` from it) going `counter`-clockwise or clockwise; the opposite
/// point of `a` when `a` and `b` are the same (a full circle).
fn arc_middle(a: Point, b: Point, radius: f64, counter: bool) -> Point {
    let cross = a[0] * b[1] - a[1] * b[0];
    let m = [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0];
    let length = (m[0] * m[0] + m[1] * m[1]).sqrt();
    if length <= radius * 1e-9 {
        // Half a circle: a quarter turn from `a`.
        return if counter {
            [-a[1], a[0]]
        } else {
            [a[1], -a[0]]
        };
    }
    let middle = [m[0] * radius / length, m[1] * radius / length];
    let short = if counter { cross > 0.0 } else { cross < 0.0 };
    if short {
        middle
    } else {
        [-middle[0], -middle[1]]
    }
}

/// The printer as `start` (start G-code) leaves it: the machine of the
/// settings with the limits the G-code sets.
pub(crate) fn machine_after(start: &str, settings: &Settings) -> Machine {
    machine_after_from(Machine::of(settings), start, settings)
}

/// `machine` with the limits that G-code `text` sets.
pub(crate) fn machine_after_from(machine: Machine, text: &str, settings: &Settings) -> Machine {
    let mut estimate = Estimator::new(settings);
    estimate.machine = machine;
    estimate.run(text, Part::Silent);
    estimate.machine
}

/// The parameters of the extended G-code command `name` (Klipper's
/// `NAME KEY=VALUE ...`, the name in any case) if `code` is that command.
fn extended<'a>(code: &'a str, name: &str) -> Option<&'a str> {
    let (first, rest) = code.split_once(char::is_whitespace).unwrap_or((code, ""));
    first.eq_ignore_ascii_case(name).then_some(rest)
}

/// The number of parameter `key` (any case) in `KEY=VALUE` pairs.
fn parameter(parameters: &str, key: &str) -> Option<f64> {
    parameters.split_whitespace().find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        if k.eq_ignore_ascii_case(key) {
            v.parse().ok()
        } else {
            None
        }
    })
}

/// The text of parameter `key` (any case) in `KEY=VALUE` pairs.
fn text_parameter<'a>(parameters: &'a str, key: &str) -> Option<&'a str> {
    parameters.split_whitespace().find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        k.eq_ignore_ascii_case(key).then_some(v)
    })
}

/// A word of G-code such as `X12.5`: its letter in upper case and number.
fn word(text: &str) -> Option<(char, f64)> {
    let mut chars = text.chars();
    let letter = chars.next()?.to_ascii_uppercase();
    if !letter.is_ascii_alphabetic() {
        return None;
    }
    let number = chars.as_str().parse::<f64>().ok()?;
    Some((letter, number))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> Settings {
        Settings {
            acceleration: 1.0e9,
            ..Settings::default()
        }
    }

    fn time(text: &str, settings: &Settings) -> (f64, f64) {
        let mut estimate = Estimator::new(settings);
        estimate.run(text, Part::StartEnd);
        (estimate.motion, estimate.heating)
    }

    #[test]
    fn moves_dwells_and_homing_take_their_time() {
        let settings = settings();
        // 60 mm at 10 mm/s, nearly without acceleration.
        let (motion, _) = time("G1 X60 F600", &settings);
        assert!((motion - 6.0).abs() < 1e-3, "{motion}");
        let (motion, _) = time("G4 P2000\nG4 S1\nG28\n", &settings);
        assert!(
            (motion - 3.0 - settings.homing_time).abs() < 1e-9,
            "{motion}"
        );
        // Relative moves add up; a move of the filament only takes its length.
        let (motion, _) = time("G91\nG1 Z10 F600\nG1 Z10\nG1 E5 F300", &settings);
        assert!((motion - 3.0).abs() < 1e-3, "{motion}");
        // Comments, unknown commands and lower case.
        let (motion, _) = time("; G1 X100\nM117 hello\ng1 x30 f600 ; go", &settings);
        assert!((motion - 3.0).abs() < 1e-3, "{motion}");
    }

    #[test]
    fn limits_take_effect_from_where_they_are_set() {
        let settings = settings();
        // 60 mm at 100 mm/s, then the same at 10 mm/s.
        let (motion, _) = time("G1 X60 F6000\nM203 X10\nG1 X0", &settings);
        assert!((motion - 0.6 - 6.0).abs() < 1e-3, "{motion}");
        // Klipper's limit of the nozzle; Marlin ignores it.
        let limit = "SET_VELOCITY_LIMIT VELOCITY=10\nG1 X60 F6000";
        let (motion, _) = time(limit, &settings);
        assert!((motion - 0.6).abs() < 1e-3, "{motion}");
        let klipper = Settings {
            flavor: slicer_profiles::Flavor::Klipper,
            ..settings.clone()
        };
        let (motion, _) = time(limit, &klipper);
        assert!((motion - 6.0).abs() < 1e-3, "{motion}");
        // What the start G-code leaves holds for the layers.
        let machine = machine_after("M204 P500 T700\nM205 J0.05", &settings);
        assert_eq!((machine.extruding, machine.travel), (500.0, 700.0));
        assert_eq!(machine.corners, crate::Corners::Deviation(0.05));
    }

    #[test]
    fn the_first_travel_counts_from_where_the_start_gcode_ends() {
        let settings = Settings {
            travel_speed: 100.0,
            ..settings()
        };
        // Homed at the origin, up to Z 10, across 30, 40 (50 mm) at 100 mm/s.
        let mut estimate = Estimator::new(&settings);
        estimate.run("G28", Part::StartEnd);
        estimate.lead_in((Some(10.0), Some(([30.0, 40.0], None))));
        let lead = estimate.motion - settings.homing_time;
        assert!((lead - 0.6).abs() < 1e-3, "{lead}");
        assert_eq!(estimate.position, [30.0, 40.0, 10.0]);
        // From where the start G-code moved the nozzle, after a `G91`.
        let mut estimate = Estimator::new(&settings);
        estimate.run("G91\nG1 X30 Y40 F3000", Part::StartEnd);
        assert!((estimate.motion - 1.0).abs() < 1e-3);
        estimate.lead_in((Some(0.0), Some(([0.0, 0.0], None))));
        assert!((estimate.motion - 1.5).abs() < 1e-3, "{}", estimate.motion);
        assert!(!estimate.relative);
        // The feed rate of the start G-code stays for what reads on.
        assert!((estimate.feed - 50.0).abs() < 1e-9);
        // The travel goes with the acceleration the writer set for it: 50 mm
        // at 100 mm/s² never reach 100 mm/s, 2 * sqrt(25 * 2 / 100) s; the
        // move of Z before it keeps that of the start G-code.
        let mut estimate = Estimator::new(&settings);
        estimate.lead_in((None, Some(([30.0, 40.0], Some(100.0)))));
        assert!((estimate.motion - 2.0_f64.sqrt()).abs() < 1e-9);
        let mut estimate = Estimator::new(&settings);
        estimate.lead_in((Some(10.0), Some(([0.0, 0.0], Some(100.0)))));
        let mut alone = Estimator::new(&settings);
        alone.lead_in((Some(10.0), None));
        assert!((estimate.motion - alone.motion).abs() < 1e-9);
    }

    #[test]
    fn custom_gcode_starts_with_the_acceleration_of_the_writer() {
        let settings = Settings::default();
        // 10 mm at 10 mm/s from rest to rest: 1 s plus 0.01 s at 1000 mm/s²,
        // plus 0.1 s at 100 mm/s².
        let run = |accel: Option<f64>, text: &str| {
            let mut estimate = Estimator::new(&settings);
            estimate.writer_accel(accel);
            estimate.run(text, Part::ToolChange);
            estimate.toolchange
        };
        assert!((run(None, "G1 X10 F600") - 1.01).abs() < 1e-9);
        assert!((run(Some(100.0), "G1 X10 F600") - 1.1).abs() < 1e-9);
        // Until it sets its own.
        let own = run(Some(100.0), "M204 S1000\nG1 X10 F600");
        assert!((own - 1.01).abs() < 1e-9, "{own}");
        // Limits set by custom G-code hold on from there.
        let machine = machine_after_from(Machine::of(&settings), "M204 T700", &settings);
        let machine = machine_after_from(machine, "M201 X50", &settings);
        assert_eq!((machine.extruding, machine.travel), (1000.0, 700.0));
        assert_eq!(machine.max_accel[0], 50.0);
    }

    /// Two 10 mm cubes for two extruders, without skirt and prime tower.
    fn two_cubes(settings: &mut Settings) -> slicer_core::Mesh {
        settings.extruder_count = 2;
        settings.skirt_loops = 0;
        settings.prime_tower_width = 0.0;
        let mut mesh = slicer_core::Mesh::cuboid(10.0, 10.0, 3.0);
        let mut other = slicer_core::Mesh::cuboid(10.0, 10.0, 3.0);
        other.translate([20.0, 0.0, 0.0]);
        other.set_extruder(0, 1);
        mesh.merge(&other);
        mesh
    }

    fn print_time(mesh: &slicer_core::Mesh, settings: &Settings) -> crate::Stats {
        let toolpaths = slicer_fdm::generate(mesh, settings).expect("slices");
        crate::write_gcode(&toolpaths, settings)
            .expect("writes")
            .stats
    }

    #[test]
    fn limits_of_tool_change_gcode_hold_for_the_layers_after_it() {
        let mut plain = Settings::default();
        let mesh = two_cubes(&mut plain);
        let changed = Settings {
            toolchange_gcode: "M204 S100".into(),
            ..plain.clone()
        };
        let started = Settings {
            start_gcode: format!("{}\nM204 S100", plain.start_gcode),
            ..plain.clone()
        };
        let both = Settings {
            start_gcode: started.start_gcode.clone(),
            ..changed.clone()
        };
        let [plain_s, changed_s, started_s, both_s] =
            [&plain, &changed, &started, &both].map(|s| print_time(&mesh, s));
        // The layers after the first change accelerate at 100 mm/s².
        assert!(plain_s.print_time_s < changed_s.print_time_s);
        assert!(changed_s.print_time_s < started_s.print_time_s);
        // A change that sets what holds already changes nothing.
        assert!((both_s.print_time_s - started_s.print_time_s).abs() < 1e-9);
        // With accelerations written per line type, the one of tool change
        // G-code holds until the writer writes another: here never, as all
        // line types take `acceleration`.
        let per_type = |s: &Settings| Settings {
            outer_wall_acceleration: s.acceleration,
            ..s.clone()
        };
        let typed = print_time(&mesh, &per_type(&changed));
        assert!((typed.print_time_s - changed_s.print_time_s).abs() < 1e-9);
        let typed_plain = print_time(&mesh, &per_type(&plain));
        assert!((typed_plain.print_time_s - plain_s.print_time_s).abs() < 1e-9);
        // The travel after the change goes at the acceleration the writer
        // sets for it, whatever the tool change G-code set.
        let slow_paths = |s: &Settings| Settings {
            outer_wall_acceleration: 300.0,
            inner_wall_acceleration: 300.0,
            infill_acceleration: 300.0,
            top_surface_acceleration: 300.0,
            first_layer_acceleration: 300.0,
            ..s.clone()
        };
        let back = print_time(&mesh, &slow_paths(&plain)).time_toolchange_s;
        let after_s100 = print_time(&mesh, &slow_paths(&changed)).time_toolchange_s;
        assert!((back - plain_s.time_toolchange_s).abs() < 1e-9);
        assert!((after_s100 - back).abs() < 1e-9);
        // Tool change G-code that moves does so at the acceleration the
        // writer set last, that of the paths.
        let park = |s: &Settings| Settings {
            toolchange_gcode: "G1 X5 Y5 F6000".into(),
            ..s.clone()
        };
        let fast = print_time(&mesh, &park(&plain)).time_toolchange_s;
        let slow = print_time(&mesh, &park(&slow_paths(&plain))).time_toolchange_s;
        assert!(slow > fast + 1.0, "{slow} {fast}");
    }

    #[test]
    fn end_gcode_moves_at_the_last_feed_rate_of_the_writer() {
        let plain = Settings {
            acceleration: 1.0e9,
            end_gcode: String::new(),
            ..Settings::default()
        };
        let mesh = slicer_core::Mesh::cuboid(10.0, 10.0, 1.0);
        let base = print_time(&mesh, &plain).time_start_end_s;
        // The writer's last move is the final retraction.
        let lifted = Settings {
            end_gcode: "G91\nG1 Z7".into(),
            ..plain.clone()
        };
        let end = print_time(&mesh, &lifted).time_start_end_s - base;
        assert!((end - 7.0 / plain.retraction_speed).abs() < 1e-3, "{end}");
    }

    #[test]
    fn jerk_holds_per_axis() {
        let settings = Settings {
            max_jerk_x: 4.0,
            ..Settings::default()
        };
        let machine = Machine::of(&settings);
        assert_eq!(machine.corners, crate::Corners::Jerk([4.0, 8.0]));
        // `M205 X` and `Y` each set their own axis.
        let machine = machine_after_from(machine, "M205 Y3", &settings);
        assert_eq!(machine.corners, crate::Corners::Jerk([4.0, 3.0]));
        let machine = machine_after_from(machine, "M205 X6 Y7", &settings);
        assert_eq!(machine.corners, crate::Corners::Jerk([6.0, 7.0]));
        // Not above `jerk`.
        let high = Settings {
            max_jerk_y: 20.0,
            ..Settings::default()
        };
        assert_eq!(Machine::of(&high).corners, crate::Corners::Jerk([8.0; 2]));
        // There and back along X at 100 mm/s, nearly without acceleration
        // beyond the corner: the turn goes at half the jerk of X (the
        // velocity changes by twice the speed), whatever that of Y.
        let fast = Settings {
            acceleration: 100.0,
            ..Settings::default()
        };
        let turn = |start: &str| time(&format!("{start}\nG1 X100 F6000\nG1 X0"), &fast).0;
        // Each 100 mm at 100 mm/s, from rest to `corner` and back: every
        // ramp from u adds (100 - u)² / (2 * 100 * 100) s to 1 s.
        let by = |corner: f64| 3.0 + (100.0 - corner).powi(2) / 10_000.0;
        assert!((turn("M205 X4 Y8") - by(2.0)).abs() < 1e-9);
        assert!((turn("M205 X4 Y1") - by(2.0)).abs() < 1e-9);
        assert!((turn("M205 X8 Y1") - by(4.0)).abs() < 1e-9);
        // A right angle with both: the velocity change (-v, v) stays in the
        // ellipse, v = 1 / sqrt(1 / 4² + 1 / 3²) = 2.4; with the same jerk
        // as before the circle, v = 8 / sqrt(2).
        let mut machine = Machine::of(&fast);
        let along = |direction: [f64; 2]| crate::Move {
            direction,
            axes: [direction[0], direction[1], 0.0, 0.0],
            length: 10.0,
            speed: 100.0,
            tool: 0,
            kind: None,
            accel: None,
            layer: 0,
            object: slicer_fdm::NO_OBJECT,
        };
        let (a, b) = (along([1.0, 0.0]), along([0.0, 1.0]));
        let square = machine.corner(&a, &b, [100.0; 2]);
        assert!((square - 8.0 / 2.0_f64.sqrt()).abs() < 1e-12, "{square}");
        machine.corners = crate::Corners::Jerk([4.0, 3.0]);
        let square = machine.corner(&a, &b, [100.0; 2]);
        assert!((square - 2.4).abs() < 1e-12, "{square}");
        // Z and the filament change their velocity by at most their own
        // jerk: straight on along X from a line taking 0.05 mm of filament
        // per mm into a travel, the filament stops from 0.05 v, so
        // v <= 1 / 0.05 with an E jerk of 1; without one nothing slows.
        let jerky = Machine::of(&Settings {
            max_jerk_z: 0.5,
            max_jerk_e: 1.0,
            ..fast.clone()
        });
        let line = crate::Move {
            axes: [1.0, 0.0, 0.0, 0.05],
            ..along([1.0, 0.0])
        };
        assert!((jerky.corner(&line, &a, [100.0; 2]) - 20.0).abs() < 1e-9);
        let plain = Machine::of(&fast);
        assert_eq!(plain.corner(&line, &a, [100.0; 2]), f64::INFINITY);
        // Up along Z after X: X stops (v <= 8), Z starts (v <= 0.5).
        let up = crate::Move {
            axes: [0.0, 0.0, 1.0, 0.0],
            ..along([0.0, 0.0])
        };
        assert!((jerky.corner(&a, &up, [100.0; 2]) - 0.5).abs() < 1e-12);
        assert!((plain.corner(&a, &up, [100.0; 2]) - 8.0).abs() < 1e-12);
        // `M205 Z` and `E` set them.
        let set = machine_after_from(plain, "M205 Z0.3 E2", &fast);
        assert_eq!(set.jerk_ze, [0.3, 2.0]);
    }

    #[test]
    fn retraction_accelerates_as_m204_r_says() {
        let settings = Settings::default();
        // 10 mm of filament at 10 mm/s: 1.01 s at 1000 mm/s², 1.1 s at 100.
        let pull = "G1 E10 F600";
        assert!((time(pull, &settings).0 - 1.01).abs() < 1e-9);
        let (slow, _) = time(&format!("M204 R100\n{pull}"), &settings);
        assert!((slow - 1.1).abs() < 1e-9, "{slow}");
        // `M204 S` and `T` leave it alone; other moves keep theirs.
        let (slow, _) = time(&format!("M204 R100\nM204 S1000 T1000\n{pull}"), &settings);
        assert!((slow - 1.1).abs() < 1e-9, "{slow}");
        let (travel, _) = time("M204 R100\nG1 X10 F600", &settings);
        assert!((travel - 1.01).abs() < 1e-9, "{travel}");
        // From the settings, also written with the machine limits.
        let retracting = Settings {
            max_accel_retracting: 100.0,
            max_jerk_x: 5.0,
            emit_machine_limits: true,
            ..Settings::default()
        };
        assert!((time(pull, &retracting).0 - 1.1).abs() < 1e-9);
        let limits = crate::machine_limits(&retracting);
        assert!(limits.contains("M204 P1000 R100 T1000 ;"), "{limits}");
        assert!(limits.contains("M205 X5 Y8 ;"), "{limits}");
        // Klipper has no retraction acceleration.
        let klipper = Settings {
            flavor: slicer_profiles::Flavor::Klipper,
            ..retracting
        };
        assert!((time(pull, &klipper).0 - 1.01).abs() < 1e-9);
        assert!((time(&format!("M204 R100\n{pull}"), &klipper).0 - 1.01).abs() < 1e-9);
    }

    #[test]
    fn arcs_take_the_length_of_the_arc() {
        let settings = settings();
        let pi = std::f64::consts::PI;
        // Half a circle of radius 10 counter-clockwise from (10, 0) to (-10, 0).
        let (motion, _) = time("G1 X10 Y0 F6000\nG3 X-10 Y0 I-10 J0 F600", &settings);
        let half = pi * 10.0 / 10.0;
        assert!((motion - 0.1 - half).abs() < 0.01, "{motion}");
        // A full circle.
        let (motion, _) = time("G1 X10 Y0 F6000\nG2 X10 Y0 I-10 J0 F600", &settings);
        assert!((motion - 0.1 - 2.0 * half).abs() < 0.03, "{motion}");
        // A quarter by radius, the short way and the long way.
        let (short, _) = time("G1 X10 F6000\nG3 X0 Y10 R10 F600", &settings);
        let (long, _) = time("G1 X10 F6000\nG3 X0 Y10 R-10 F600", &settings);
        assert!((short - 0.1 - half / 2.0).abs() < 0.01, "{short}");
        assert!((long - 0.1 - 3.0 * half / 2.0).abs() < 0.02, "{long}");
    }

    #[test]
    fn heating_counts_only_when_waited_for() {
        let rates = Settings {
            nozzle_heat_rate: 2.0,
            bed_heat_rate: 1.0,
            ..settings()
        };
        // From 25 to 60 °C at 1 °C/s.
        let (_, heating) = time("M190 S60", &rates);
        assert!((heating - 35.0).abs() < 1e-9, "{heating}");
        // Setting without waiting takes no time.
        assert_eq!(time("M104 S215\nM140 S60", &rates).1, 0.0);
        // The bed heats while the printer homes; the nozzle while the bed
        // is waited for, then the rest.
        let (motion, heating) = time("M140 S60\nM104 S215\nG28\nM190 S60\nM109 S215", &rates);
        assert_eq!(motion, rates.homing_time);
        let bed = 35.0 - rates.homing_time;
        let nozzle = (215.0 - 25.0) / 2.0 - rates.homing_time - bed;
        assert!((heating - bed - nozzle).abs() < 1e-9, "{heating}");
        // `S` does not wait for cooling, `R` does.
        let (_, heating) = time("M109 S200\nM109 S180", &rates);
        assert!((heating - 87.5).abs() < 1e-9, "{heating}");
        let (_, heating) = time("M109 S200\nM109 R180", &rates);
        assert!((heating - 97.5).abs() < 1e-9, "{heating}");
        // Every extruder has its own nozzle.
        let (_, heating) = time("M109 S205\nT1\nM109 S205\nM109 T0 S205", &rates);
        assert!((heating - 180.0).abs() < 1e-9, "{heating}");
        // `M116` waits for all.
        let (_, heating) = time("M104 S125\nM140 S45\nM116", &rates);
        assert!((heating - 50.0).abs() < 1e-9, "{heating}");
        // Without rates heating is left out.
        assert_eq!(time("M190 S60\nM109 S215", &settings()).1, 0.0);
    }

    #[test]
    fn klipper_waits_as_klipper_does() {
        let rates = Settings {
            nozzle_heat_rate: 2.0,
            bed_heat_rate: 1.0,
            flavor: Flavor::Klipper,
            ..settings()
        };
        // `M109` and `M190` with `S` wait for cooling too.
        let (_, heating) = time("M109 S200\nM109 S180", &rates);
        assert!((heating - 97.5).abs() < 1e-9, "{heating}");
        let (_, heating) = time("M190 S60\nM190 S50", &rates);
        assert!((heating - 45.0).abs() < 1e-9, "{heating}");
        // 0 turns the heater off without a wait; `R` and `M116` are not
        // Klipper's.
        assert_eq!(time("M109 S200\nM109 S0", &rates).1, 87.5);
        assert_eq!(time("M109 R200", &rates).1, 0.0);
        assert_eq!(time("M104 S125\nM116", &rates).1, 0.0);
        // `SET_HEATER_TEMPERATURE` sets a target without waiting, then
        // `TEMPERATURE_WAIT` waits until the sensor is in its range.
        let set = "SET_HEATER_TEMPERATURE HEATER=extruder TARGET=225";
        assert_eq!(time(set, &rates).1, 0.0);
        let (_, heating) = time(
            &format!("{set}\nTEMPERATURE_WAIT SENSOR=extruder MINIMUM=215"),
            &rates,
        );
        assert!((heating - 95.0).abs() < 1e-9, "{heating}");
        // Time passing counts, here homing.
        let wait = "set_heater_temperature heater=heater_bed target=60\nG28\nTEMPERATURE_WAIT SENSOR=heater_bed MINIMUM=55 MAXIMUM=65";
        let (motion, heating) = time(wait, &rates);
        assert_eq!(motion, rates.homing_time);
        assert!(
            (heating - 30.0 + rates.homing_time).abs() < 1e-9,
            "{heating}"
        );
        // Cooling down to a maximum; the second extruder by its name.
        let cool = "M109 T1 S200\nSET_HEATER_TEMPERATURE HEATER=extruder1\nTEMPERATURE_WAIT SENSOR=extruder1 MAXIMUM=100";
        let (_, heating) = time(cool, &rates);
        assert!((heating - 87.5 - 50.0).abs() < 1e-9, "{heating}");
        // A range the heater does not head for, and unknown sensors, take
        // no time.
        assert_eq!(
            time("TEMPERATURE_WAIT SENSOR=extruder MINIMUM=100", &rates).1,
            0.0
        );
        assert_eq!(
            time("TEMPERATURE_WAIT SENSOR=chamber MINIMUM=40", &rates).1,
            0.0
        );
        // Marlin ignores Klipper's commands and waits as before.
        let marlin = Settings {
            flavor: Flavor::Marlin,
            ..rates.clone()
        };
        assert_eq!(
            time(
                &format!("{set}\nTEMPERATURE_WAIT SENSOR=extruder MINIMUM=215"),
                &marlin
            )
            .1,
            0.0
        );
        assert_eq!(time("M109 S200\nM109 S180", &marlin).1, 87.5);
        assert_eq!(time("M104 S125\nM116", &marlin).1, 50.0);
    }

    #[test]
    fn without_count_only_heaters_and_tools_count() {
        let rates = Settings {
            nozzle_heat_rate: 2.0,
            ..settings()
        };
        let mut estimate = Estimator::new(&rates);
        estimate.run("G1 X100 F600\nG4 S5\nG28\nT1\nM109 S45", Part::Silent);
        assert_eq!(estimate.motion, 0.0);
        assert_eq!(estimate.tool, 1);
        assert!((estimate.heating - 10.0).abs() < 1e-9);
        // Time passing heats too.
        estimate.run("M104 T0 S45", Part::Silent);
        estimate.pass(4.0);
        estimate.run("M109 T0 S45", Part::Silent);
        assert!(
            (estimate.heating - 16.0).abs() < 1e-9,
            "{}",
            estimate.heating
        );
    }
}
